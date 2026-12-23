// Shared types, host-inventory readers, and per-host mutation helpers for MarketComputers.
// Reads real host state across the local computer (`ctx.port` + `LiveSettings` + `LiveNative`)
// and paired remote computers (`RemoteHub.port` + `RemoteHub.marketAdminPort` + `updatesPort`),
// translating everything into `@shared/marketplace-computers` structures without faking results.
import type { AgentStatus } from '@shared/agent-host'
import { isAgentId, type AgentId } from '@shared/agents'
import { listingIdOf, type CommunityStanding } from '@shared/market-community'
import {
  mcpFingerprint,
  skillTitle,
  specInputs,
  type MarketConnection,
  type MarketServer,
  type MarketSkill,
  type McpOAuth,
  type McpSpec,
  type SkillSource,
  type SkillUpdateInfo,
} from '@shared/marketplace'
import {
  thingKey,
  type AttentionState,
  type ComputerFacts,
  type ComputerThing,
  type MatrixKind,
  type ThingState,
} from '@shared/marketplace-computers'
import { formatCatalogPublisher } from '@shared/marketplace-discover'
import { communityUpdateVersion, settledVersion } from '@shared/marketplace-updates'
import type { McpCheck } from '@shared/mcp-discovery'
import type { McpToolChanges } from '@shared/mcp-insight'
import {
  nativePluginLocaleText,
  type NativePluginId,
  type NativePluginRecord,
} from '@shared/native-plugins'
import type { Platform } from '@shared/platform'
import {
  missingSettings,
  pluginItem,
  pluginState,
  pluginText,
  type InstalledKettuPlugin,
  type PluginSource,
} from '@shared/plugins'
import {
  applyListEdit,
  type ListEdit,
  type SettingsFile,
  type SettingsPatch,
} from '@shared/settings'
import { LEGACY_OFFICIAL, type WireWorkflowEntry } from '@shared/workflow'
import {
  mergeSettings,
  SettingsError,
  validateSettingsPatch,
} from '../../../src/host-services/settings-schema'
import type { WirePluginInstallPreview } from './live-market-plugins'
import type { RemoteMarketAdmin, WireServerInput } from './live-market-servers'
import type { LiveNative } from './live-native'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export const MAX_HOST_ID_CHARS = 128
export const MAX_ITEM_ID_CHARS = 200
export const MAX_TITLE_CHARS = 160
export const MAX_META_CHARS = 240
export const MAX_REASON_CHARS = 320
export const MAX_BATCH_KEYS = 128
export const MAX_BATCH_HOSTS = 32
export const MAX_PLAN_HANDLE_CHARS = 64

export const COMPARE_PLAN_HANDLE_RE = /^cmpplan_[0-9a-f]{32}$/
const NO_SKILLS_EDIT_RE = /Unknown setting "marketplace\.(mcpEdit|skillsEdit)"/
const OFFICIAL_HANDLES = new Set(['kettu', 'kettu-labs'])
const KNOWN_PLATFORMS: ReadonlySet<string> = new Set(['darwin', 'win32', 'linux'])

export type ThingSourceRecord =
  | { kind: 'mcp'; server: MarketServer }
  | { kind: 'skill'; skill: MarketSkill; source: SkillSource | null }
  | {
      kind: 'workflow'
      listingId: string | null
      entryId: string
      entry: WireWorkflowEntry
      removable: boolean
    }
  | { kind: 'plugin'; plugin: InstalledKettuPlugin; source: PluginSource }
  | { kind: 'native'; record: NativePluginRecord }

export interface HostThingEntry {
  thing: ComputerThing
  source: ThingSourceRecord
  brand: string | null
  official: boolean
  activeMemoryLayers: string[]
  removable: boolean
}

export interface HostInventory {
  hostId: string | null
  generation: number | null
  readAt: number
  cloudEnabled: boolean
  marketplaceCatalog: boolean
  servers: MarketServer[]
  skills: MarketSkill[]
  plugins: InstalledKettuPlugin[]
  workflows: WireWorkflowEntry[]
  nativePlugins: NativePluginRecord[]
  standings: Record<string, CommunityStanding>
  mcpChecks: Record<string, McpCheck>
  connections: Record<string, MarketConnection>
  mcpToolChanges: Record<string, McpToolChanges>
  skillUpdates: Record<string, SkillUpdateInfo>
  entries: HostThingEntry[]
  /** Non-fatal read error code when host was reachable but one or more reads failed. */
  errorCode: string | null
}

export interface InstallFailureRecord {
  hostId: string | null
  key: string
  kind: MatrixKind
  name: string
  meta: string
  reason: string | null
  at: number
}

export interface WireComputerFacts {
  id: string | null
  name: string
  platform: Platform
  thisComputer: boolean
  online: boolean
  connecting: boolean
  lastOnlineAt: number | null
  desktop: boolean | null
  owned: boolean
  via: string | null
  generation: number | null
  cachedOnly: boolean
  readError: string | null
}

export interface WireComputerThing {
  key: string
  kind: MatrixKind
  name: string
  meta: string
  state: ThingState
  version: string | null
  latest: string | null
  account: string | null
  portable: boolean
  ownToken: boolean
  desktopOnly: boolean
  platforms: Platform[] | null
  remoteInstallable: boolean
  ask: 'consent' | 'sign-in' | 'key' | null
  brand: string | null
  official: boolean
  removable: boolean
  activeMemoryLayers: string[]
  sourceKind: 'mcp' | 'skill' | 'workflow' | 'plugin' | 'native'
  itemId: string
  listingId: string | null
}

export type WireMatrixCell =
  | { kind: 'has'; state: ThingState; version: string | null; latest: string | null }
  | { kind: 'add' }
  | { kind: 'cannot' }
  | { kind: 'none' }

export interface WireMatrixRow {
  key: string
  kind: MatrixKind
  name: string
  meta: string
  brand: string | null
  official: boolean
  itemId: string
  listingId: string | null
  sourceKind: 'mcp' | 'skill' | 'workflow' | 'plugin' | 'native'
  ask: 'consent' | 'sign-in' | 'key' | null
  cells: Record<string, WireMatrixCell>
}

export interface WireMatrixGroup {
  kind: MatrixKind
  rows: WireMatrixRow[]
}

export interface WireNeedsYouItem {
  id: string
  hostId: string | null
  hostName: string
  key: string
  kind: MatrixKind
  name: string
  meta: string
  why: AttentionState
  reason: string | null
  notInstalled: boolean
  actionKind: 'retryInstall' | 'signIn' | 'checkMcp' | 'startProgram' | 'restartNative' | 'review'
  itemId: string
  listingId: string | null
}

export interface WireSetUpGap {
  from: string | null
  fromName: string
  to: string | null
  toName: string
  missingCount: number
}

export interface WireOtherComputerItem {
  key: string
  thing: WireComputerThing
  hostIds: (string | null)[]
  count: number
  installable: boolean
}

export interface WireInstallFailure {
  id: string
  hostId: string | null
  key: string
  kind: MatrixKind
  name: string
  meta: string
  reason: string | null
  at: number
}

export interface WireComputerWhy {
  kind:
    | 'not-yours'
    | 'connecting'
    | 'offline'
    | 'needs-desktop'
    | 'platform'
    | 'from-there'
    | 'installed'
    | 'conflict'
  lastOnlineAt?: number | null
  platforms?: Platform[]
  text?: string
}

export type WireRailRowState =
  | { kind: 'connecting' }
  | { kind: 'busy' }
  | { kind: 'ready'; version: string | null; account: string | null }
  | { kind: 'update'; version: string | null; latest: string }
  | { kind: 'attention'; state: AttentionState; version: string | null }
  | { kind: 'failed'; reason: string | null }
  | { kind: 'offline'; installed: boolean; version: string | null; lastOnlineAt: number | null }
  | { kind: 'cannot'; why: WireComputerWhy }
  | { kind: 'missing' }

export interface WireRailComputerRow {
  computer: WireComputerFacts
  row: WireRailRowState
  picked: boolean
  cannotRun: boolean
  why: WireComputerWhy[]
  installed: boolean
  removable: boolean
  activeMemoryLayers: string[]
  requiresOAuth: boolean
}

export interface WireQueuedAsk {
  askKind: 'plugin-consent' | 'mcp-oauth' | 'mcp-keys'
  hostId: string | null
  hostName: string
  hostGeneration: number | null
  thingKey: string
  name: string
  meta: string
  itemId: string
  listingId: string | null
  pluginSource?: PluginSource
  publisher?: string | null
  official?: boolean
  inputs?: WireServerInput[]
  oauthFlow?: 'browser' | 'device' | null
}

export interface WireInstallTargetResult {
  hostId: string | null
  hostName: string
  ok: boolean
  outcome: 'done' | 'asks' | 'failed'
  errorCode: string | null
  reason: string | null
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function hasForbiddenChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

export function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
    .trim()
  return cleaned.length > maxLen ? `${cleaned.slice(0, maxLen - 1)}…` : cleaned
}

export function normalizePlatform(raw: unknown): Platform {
  if (typeof raw === 'string' && KNOWN_PLATFORMS.has(raw)) {
    return raw as Platform
  }
  if (typeof raw === 'string') {
    const lower = raw.toLowerCase()
    if (lower.includes('mac') || lower.includes('darwin')) return 'darwin'
    if (lower.includes('win')) return 'win32'
  }
  return 'linux'
}

export function hostCellKey(hostId: string | null): string {
  return hostId ?? '__local__'
}

export function failureKey(hostId: string | null, key: string): string {
  return `${hostId ?? ''}|${key}`
}

export function checkAllowedKeys(
  data: Record<string, unknown>,
  allowed: ReadonlySet<string>,
): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

export function parseOptionalHostId(value: unknown): string | null {
  if (value === null || value === undefined || value === '') return null
  if (typeof value !== 'string' || value.length > MAX_HOST_ID_CHARS || hasForbiddenChars(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

export function parseHostIdList(value: unknown, max = MAX_BATCH_HOSTS): (string | null)[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > max) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string | null>()
  const out: (string | null)[] = []
  for (const raw of value) {
    const id = parseOptionalHostId(raw)
    if (!seen.has(id)) {
      seen.add(id)
      out.push(id)
    }
  }
  return out
}

export function parseExpectedGenerations(value: unknown): Map<string, number> {
  const map = new Map<string, number>()
  if (value === undefined || value === null) return map
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length > MAX_BATCH_HOSTS) throw new PreviewError('invalid_request')
  for (const [hostId, gen] of entries) {
    if (hostId.length === 0 || hostId.length > MAX_HOST_ID_CHARS || hasForbiddenChars(hostId)) {
      throw new PreviewError('invalid_request')
    }
    if (gen === null || gen === undefined) continue
    if (typeof gen !== 'number' || !Number.isSafeInteger(gen) || gen < 0) {
      throw new PreviewError('invalid_request')
    }
    map.set(hostId, gen)
  }
  return map
}

export function parseAgentsChoice(value: unknown): 'all' | AgentId[] {
  if (value === undefined || value === 'all') return 'all'
  if (!Array.isArray(value) || value.length > 64) {
    throw new PreviewError('invalid_request')
  }
  const out: AgentId[] = []
  const seen = new Set<string>()
  for (const entry of value) {
    if (typeof entry !== 'string' || !isAgentId(entry)) {
      throw new PreviewError('invalid_request')
    }
    if (!seen.has(entry)) {
      seen.add(entry)
      out.push(entry)
    }
  }
  return out.length > 0 ? out : 'all'
}

export function mcpOAuthFlowOf(spec: McpSpec): McpOAuth['flow'] | null {
  return spec.type === 'http' ? (spec.oauth?.flow ?? null) : null
}

export function mcpAsksFirst(spec: McpSpec): boolean {
  return specInputs(spec).some((input) => input.required || input.secret)
}

export function mcpServerAsks(server: MarketServer): boolean {
  return Boolean(mcpOAuthFlowOf(server.spec)) || mcpAsksFirst(server.spec)
}

export function projectWireServerInputs(spec: McpSpec): WireServerInput[] {
  return specInputs(spec).map((input) => ({
    name: input.name,
    label: sanitizeText(input.title ?? input.name, 120) || input.name,
    description: sanitizeText(input.description ?? '', 300),
    secret: input.secret === true,
    required: input.required === true,
    prefix: typeof input.prefix === 'string' ? input.prefix : null,
    isSet: false,
  }))
}

export function pluginKeyOfSource(source: PluginSource): string {
  if (source.kind === 'kettu') return thingKey('plugins', source.id)
  return thingKey(
    'plugins',
    `${source.kind}:${source.kind === 'github' ? source.url : source.path}`,
  )
}

function handleLabel(origin: string | null | undefined): string | null {
  const handle = /^@([^/]+)/.exec(origin ?? '')?.[1]
  if (!handle) return null
  return OFFICIAL_HANDLES.has(handle) ? 'Kettu' : `@${handle}`
}

function serverMeta(server: MarketServer): string {
  if (server.source === 'kettu') {
    return handleLabel(listingIdOf(server.id)) ?? 'Community'
  }
  const fromId = formatCatalogPublisher(null, server.id)
  return fromId || 'Added by you'
}

function skillMeta(skill: MarketSkill): string {
  if (skill.source === 'kettu') return handleLabel(skill.origin) ?? 'Kettu'
  if (skill.source === 'catalog') {
    const owner = skill.id.split(':')[0]?.split('/')[0] ?? ''
    return formatCatalogPublisher(owner) || owner || 'Skill'
  }
  if (skill.source === 'github') {
    const owner = /github\.com\/([^/]+)/i.exec(skill.origin)?.[1] ?? ''
    return formatCatalogPublisher(owner) || 'GitHub'
  }
  return 'Added by you'
}

function pluginProgramDown(plugin: InstalledKettuPlugin): boolean {
  return plugin.enabled && plugin.program?.state === 'failed'
}

function workflowListingOrigin(
  entry: WireWorkflowEntry,
): { listingId: string; version: string | null; handle: string; official: boolean } | null {
  if (entry.origin?.kind !== 'community') return null
  return {
    listingId: entry.origin.listingId,
    version: entry.origin.version ?? null,
    handle: entry.origin.handle,
    official: entry.origin.official,
  }
}

function workflowHasProblem(entry: WireWorkflowEntry): boolean {
  if (Array.isArray(entry.problems) && entry.problems.length > 0) return true
  if (entry.approval === 'pending') return true
  return false
}

/** Matches upstream `agentsOn(scope, agents)`: keeps registered agents present on target, else `'all'`. */
export async function resolveTargetAgents(
  port: HostRequester,
  agents: 'all' | readonly AgentId[],
): Promise<'all' | AgentId[]> {
  if (agents === 'all') return 'all'
  try {
    const list: AgentStatus[] = await port.request('agents.list', undefined)
    const known = new Set(
      list
        .filter((agent) => agent && agent.registered !== false && isAgentId(agent.id))
        .map((agent) => agent.id),
    )
    const kept = agents.filter((id) => known.has(id))
    return kept.length > 0 ? kept : 'all'
  } catch {
    return 'all'
  }
}

/** Projects raw host data into normalized `HostThingEntry[]` matching upstream `computer-things.ts`. */
export function buildHostThingEntries(input: {
  thisComputer: boolean
  locale: string
  servers: readonly MarketServer[]
  skills: readonly MarketSkill[]
  plugins: readonly InstalledKettuPlugin[]
  workflows: readonly WireWorkflowEntry[]
  nativePlugins: readonly NativePluginRecord[]
  standings: Readonly<Record<string, CommunityStanding>>
  mcpChecks: Readonly<Record<string, McpCheck>>
  connections: Readonly<Record<string, MarketConnection>>
  mcpToolChanges: Readonly<Record<string, McpToolChanges>>
  skillUpdates: Readonly<Record<string, SkillUpdateInfo>>
}): HostThingEntry[] {
  const entries: HostThingEntry[] = []

  for (const server of input.servers) {
    if (server.source === 'plugin') continue
    const check = input.mcpChecks[server.id]
    const connection = input.connections[server.id]
    const toolsChanged = Boolean(input.mcpToolChanges[server.id])
    const signsIn = Boolean(mcpOAuthFlowOf(server.spec))
    const listingId = server.source === 'kettu' ? listingIdOf(server.id) : null
    const latest = listingId
      ? communityUpdateVersion(input.standings[listingId], server.version)
      : null

    let state: ThingState = 'ok'
    if (!server.on) state = 'off'
    if (latest) state = 'update'
    if (server.on && toolsChanged) state = 'review'
    if (server.on) {
      if (check?.state === 'error') state = 'failed'
      else if (
        check?.state === 'needs-sign-in' ||
        (signsIn && connection && connection.state !== 'connected')
      ) {
        state = 'sign-in'
      }
    }

    entries.push({
      thing: {
        key: thingKey('mcp', server.id),
        kind: 'mcp',
        name: sanitizeText(server.title || server.name, MAX_TITLE_CHARS) || server.id,
        meta: sanitizeText(serverMeta(server), MAX_META_CHARS),
        state,
        version: server.version ?? null,
        latest,
        account: connection?.state === 'connected' ? (connection.account ?? null) : null,
        portable: server.source === 'registry' || server.source === 'kettu',
        ...(signsIn
          ? { ask: 'sign-in' as const }
          : mcpAsksFirst(server.spec)
            ? { ask: 'key' as const }
            : {}),
      },
      source: { kind: 'mcp', server },
      brand: null,
      official: false,
      activeMemoryLayers: [],
      removable: !pluginItem(server.id),
    })
  }

  for (const skill of input.skills) {
    if (skill.source === 'plugin') continue
    const info = input.skillUpdates[skill.id]
    const listingId = skill.source === 'kettu' ? listingIdOf(skill.id) : null
    const communityVer = listingId
      ? communityUpdateVersion(input.standings[listingId], skill.version)
      : null
    const latest = communityVer ?? (info?.hasUpdate ? (info.latest ?? skill.version) : null)
    const source: SkillSource | null =
      skill.source === 'kettu' && listingId
        ? { kind: 'kettu', id: listingId }
        : skill.source === 'catalog'
          ? { kind: 'catalog', id: skill.id }
          : skill.source === 'github' && skill.origin
            ? { kind: 'github', url: skill.origin }
            : null

    entries.push({
      thing: {
        key: thingKey('skills', skill.id),
        kind: 'skills',
        name: sanitizeText(skillTitle(skill), MAX_TITLE_CHARS) || skill.name,
        meta: sanitizeText(skillMeta(skill), MAX_META_CHARS),
        state: latest ? 'update' : skill.on ? 'ok' : 'off',
        version: skill.version ?? null,
        latest,
        portable: source !== null && (skill.source === 'kettu' || skill.source === 'catalog'),
      },
      source: { kind: 'skill', skill, source },
      brand: null,
      official: false,
      activeMemoryLayers: [],
      removable: !pluginItem(skill.id),
    })
  }

  for (const plugin of input.plugins) {
    const pState = pluginState(plugin)
    const latest = plugin.held?.version ?? plugin.availableUpdate?.version ?? null
    const hasUpdate = plugin.held !== null || Boolean(plugin.availableUpdate)
    const title =
      sanitizeText(
        pluginText(
          plugin.contents.titles,
          plugin.contents.title || plugin.contents.name,
          input.locale,
        ) || plugin.contents.name,
        MAX_TITLE_CHARS,
      ) || plugin.id
    const own = (plugin.contents.settings ?? []).some(
      (setting) => setting.type === 'secret' && setting.required,
    )
    const publisher =
      plugin.source.kind === 'kettu'
        ? (handleLabel(plugin.origin) ?? 'Kettu')
        : plugin.source.kind === 'github'
          ? (URL.parse(plugin.source.url)?.pathname.split('/')[1] ?? 'GitHub')
          : (plugin.contents.author ?? 'Added by you')

    let shaped: ThingState = plugin.enabled ? 'ok' : 'off'
    if (hasUpdate) shaped = plugin.held ? 'review' : 'update'
    if (pState === 'recalled') shaped = 'recalled'
    else if ((plugin.enabled && pState === 'error') || pluginProgramDown(plugin)) shaped = 'failed'
    else if (plugin.enabled && missingSettings(plugin).length > 0) shaped = 'setup'

    entries.push({
      thing: {
        key: pluginKeyOfSource(plugin.source),
        kind: 'plugins',
        name: title,
        meta: sanitizeText(own ? `${publisher} · own token` : publisher, MAX_META_CHARS),
        state: shaped,
        version: plugin.contents.version ?? plugin.revision ?? null,
        latest: hasUpdate ? (latest ?? plugin.revision ?? null) : null,
        portable: plugin.source.kind !== 'local' && !plugin.development,
        ownToken: own,
        ask: 'consent',
      },
      source: { kind: 'plugin', plugin, source: plugin.source },
      brand: null,
      official: publisher === 'Kettu',
      activeMemoryLayers: Array.isArray(plugin.activeMemoryLayers)
        ? [...plugin.activeMemoryLayers]
        : [],
      removable: true,
    })
  }

  for (const entry of input.workflows) {
    const origin = workflowListingOrigin(entry)
    const latest = origin
      ? communityUpdateVersion(input.standings[origin.listingId], settledVersion(entry))
      : null
    let state: ThingState = entry.enabled === false ? 'off' : 'ok'
    if (latest || entry.pending) state = 'review'
    if (workflowHasProblem(entry)) state = 'setup'

    entries.push({
      thing: {
        key: origin ? thingKey('workflows', origin.listingId) : thingKey('workflows', entry.id),
        kind: 'workflows',
        name: sanitizeText(entry.name || entry.id, MAX_TITLE_CHARS) || entry.id,
        meta: sanitizeText(
          origin ? (origin.official ? 'Kettu' : `@${origin.handle}`) : 'Added by you',
          MAX_META_CHARS,
        ),
        state,
        version: origin?.version ?? null,
        latest,
        portable: origin !== null,
      },
      source: {
        kind: 'workflow',
        listingId: origin?.listingId ?? null,
        entryId: entry.id,
        entry,
        removable: entry.source !== LEGACY_OFFICIAL && entry.origin?.kind !== 'plugin',
      },
      brand: null,
      official: origin?.official === true,
      activeMemoryLayers: [],
      removable: entry.source !== LEGACY_OFFICIAL && entry.origin?.kind !== 'plugin',
    })
  }

  if (input.thisComputer) {
    for (const record of input.nativePlugins) {
      if (record.installState === 'not-installed') continue
      const text = nativePluginLocaleText(record.manifest, input.locale)
      const failed = record.runState.state === 'failed'
      const update = record.installState === 'installed' && Boolean(record.updateAvailable)
      entries.push({
        thing: {
          key: thingKey('native', record.id),
          kind: 'plugins',
          name: sanitizeText(text.title || record.id, MAX_TITLE_CHARS) || record.id,
          meta: sanitizeText(`Desktop app · ${record.platformLabel}`, MAX_META_CHARS),
          state: record.recall?.stopped ? 'recalled' : failed ? 'failed' : update ? 'update' : 'ok',
          version: record.installedVersion ?? record.manifest.version ?? null,
          latest: update ? (record.latestVersion ?? null) : null,
          portable: true,
          desktopOnly: true,
          platforms: [...record.manifest.platforms],
          remoteInstallable: false,
        },
        source: { kind: 'native', record },
        brand: record.id === 'sh.kettu.remote-desktop' ? 'remote-desktop' : null,
        official: true,
        activeMemoryLayers: [],
        removable: false,
      })
    }
  }

  return entries
}

export function projectWireThing(entry: HostThingEntry): WireComputerThing {
  const { thing, source } = entry
  let itemId = thing.key
  let listingId: string | null = null
  switch (source.kind) {
    case 'mcp':
      itemId = source.server.id
      listingId = source.server.source === 'kettu' ? listingIdOf(source.server.id) : null
      break
    case 'skill':
      itemId = source.skill.id
      listingId = source.skill.source === 'kettu' ? listingIdOf(source.skill.id) : null
      break
    case 'workflow':
      itemId = source.entryId
      listingId = source.listingId
      break
    case 'plugin':
      itemId = source.plugin.id
      listingId = source.source.kind === 'kettu' ? source.source.id : null
      break
    case 'native':
      itemId = source.record.id
      listingId = null
      break
  }
  return {
    key: thing.key,
    kind: thing.kind,
    name: thing.name,
    meta: thing.meta,
    state: thing.state,
    version: thing.version,
    latest: thing.latest ?? null,
    account: thing.account ?? null,
    portable: thing.portable,
    ownToken: thing.ownToken === true,
    desktopOnly: thing.desktopOnly === true,
    platforms: thing.platforms ? [...thing.platforms] : null,
    remoteInstallable: thing.remoteInstallable !== false,
    ask: thing.ask ?? null,
    brand: entry.brand,
    official: entry.official,
    removable: entry.removable,
    activeMemoryLayers: [...entry.activeMemoryLayers],
    sourceKind: source.kind,
    itemId,
    listingId,
  }
}

async function safeRequest<T>(promise: Promise<T>, fallback: T): Promise<T> {
  try {
    return await promise
  } catch {
    return fallback
  }
}

/** Reads complete Marketplace inventory for the local computer (`hostId === null`). */
export async function readLocalHostInventory(input: {
  port: HostRequester
  settings?: LiveSettings
  native?: LiveNative
  locale: string
  cloudEnabled: boolean
  marketplaceCatalog: boolean
  refreshUpdates: boolean
}): Promise<HostInventory> {
  const snap = input.settings?.snapshot()
  const servers = snap ? structuredClone(snap.marketplace.mcp) : []
  const skills = snap ? structuredClone(snap.marketplace.skills) : []
  const catalogOn = input.cloudEnabled || input.marketplaceCatalog

  const [
    pluginsRes,
    workflowsRes,
    mcpChecks,
    connections,
    toolChangesList,
    communityInstalled,
    skillUpdatesRes,
    nativePlugins,
  ] = await Promise.all([
    safeRequest(input.port.request('plugins.list', undefined), { plugins: [] }),
    safeRequest(input.port.request('workflows.list', undefined), []),
    safeRequest(input.port.request('market.mcpChecks', undefined), {} as Record<string, McpCheck>),
    safeRequest(
      input.port.request('market.connections', undefined),
      {} as Record<string, MarketConnection>,
    ),
    safeRequest(input.port.request('market.mcpToolChanges', undefined), [] as McpToolChanges[]),
    catalogOn
      ? safeRequest(
          input.port.request('market.communityInstalled', {
            ...(input.refreshUpdates ? { refresh: true } : {}),
          }),
          { plugins: [], standings: {} as Record<string, CommunityStanding> },
        )
      : Promise.resolve({ plugins: [], standings: {} as Record<string, CommunityStanding> }),
    input.refreshUpdates && skills.length > 0
      ? safeRequest(input.port.request('market.checkSkillUpdates', {}), {
          updates: {} as Record<string, SkillUpdateInfo>,
        })
      : Promise.resolve({ updates: {} as Record<string, SkillUpdateInfo> }),
    input.native
      ? safeRequest(input.native.listNativePlugins(), [] as NativePluginRecord[])
      : Promise.resolve([] as NativePluginRecord[]),
  ])

  const mcpToolChanges: Record<string, McpToolChanges> = {}
  for (const item of toolChangesList) {
    if (item && typeof item.serverId === 'string') {
      mcpToolChanges[item.serverId] = item
    }
  }
  const standings = communityInstalled.standings ?? {}
  const skillUpdates = skillUpdatesRes.updates ?? {}
  const plugins = pluginsRes.plugins ?? []
  const workflows = Array.isArray(workflowsRes) ? workflowsRes : []

  const entries = buildHostThingEntries({
    thisComputer: true,
    locale: input.locale,
    servers,
    skills,
    plugins,
    workflows,
    nativePlugins,
    standings,
    mcpChecks,
    connections,
    mcpToolChanges,
    skillUpdates,
  })

  return {
    hostId: null,
    generation: null,
    readAt: Date.now(),
    cloudEnabled: input.cloudEnabled,
    marketplaceCatalog: input.marketplaceCatalog,
    servers,
    skills,
    plugins,
    workflows,
    nativePlugins,
    standings,
    mcpChecks,
    connections,
    mcpToolChanges,
    skillUpdates,
    entries,
    errorCode: null,
  }
}

/** Reads complete Marketplace inventory for an online paired remote computer via `RemoteHub`. */
export async function readRemoteHostInventory(input: {
  hostId: string
  generation: number | null
  port: HostRequester
  admin: RemoteMarketAdmin
  locale: string
  refreshUpdates: boolean
}): Promise<HostInventory> {
  const settingsPart = await input.admin.getSettings()
  const servers = structuredClone(settingsPart.marketplace?.mcp ?? [])
  const skills = structuredClone(settingsPart.marketplace?.skills ?? [])
  const cloudEnabled = settingsPart.cloud?.enabled !== false
  const marketplaceCatalog = settingsPart.cloud?.marketplaceCatalog === true
  const catalogOn = cloudEnabled || marketplaceCatalog

  const [
    pluginsRes,
    workflowsRes,
    mcpChecks,
    connections,
    toolChangesList,
    communityInstalled,
    skillUpdatesRes,
  ] = await Promise.all([
    safeRequest(input.port.request('plugins.list', undefined), { plugins: [] }),
    safeRequest(input.port.request('workflows.list', undefined), []),
    safeRequest(input.port.request('market.mcpChecks', undefined), {} as Record<string, McpCheck>),
    safeRequest(
      input.port.request('market.connections', undefined),
      {} as Record<string, MarketConnection>,
    ),
    safeRequest(input.port.request('market.mcpToolChanges', undefined), [] as McpToolChanges[]),
    catalogOn
      ? safeRequest(
          input.port.request('market.communityInstalled', {
            ...(input.refreshUpdates ? { refresh: true } : {}),
          }),
          { plugins: [], standings: {} as Record<string, CommunityStanding> },
        )
      : Promise.resolve({ plugins: [], standings: {} as Record<string, CommunityStanding> }),
    input.refreshUpdates && skills.length > 0
      ? safeRequest(input.port.request('market.checkSkillUpdates', {}), {
          updates: {} as Record<string, SkillUpdateInfo>,
        })
      : Promise.resolve({ updates: {} as Record<string, SkillUpdateInfo> }),
  ])

  const mcpToolChanges: Record<string, McpToolChanges> = {}
  for (const item of toolChangesList) {
    if (item && typeof item.serverId === 'string') {
      mcpToolChanges[item.serverId] = item
    }
  }
  const standings = communityInstalled.standings ?? {}
  const skillUpdates = skillUpdatesRes.updates ?? {}
  const plugins = pluginsRes.plugins ?? []
  const workflows = Array.isArray(workflowsRes) ? workflowsRes : []

  const entries = buildHostThingEntries({
    thisComputer: false,
    locale: input.locale,
    servers,
    skills,
    plugins,
    workflows,
    nativePlugins: [],
    standings,
    mcpChecks,
    connections,
    mcpToolChanges,
    skillUpdates,
  })

  return {
    hostId: input.hostId,
    generation: input.generation,
    readAt: Date.now(),
    cloudEnabled,
    marketplaceCatalog,
    servers,
    skills,
    plugins,
    workflows,
    nativePlugins: [],
    standings,
    mcpChecks,
    connections,
    mcpToolChanges,
    skillUpdates,
    entries,
    errorCode: null,
  }
}

/** Applies a `skillsEdit` on a remote host via `RemoteMarketAdmin`, falling back to whole-list for older hosts. */
export async function applyRemoteSkillsEdit(
  admin: RemoteMarketAdmin,
  edit: ListEdit<MarketSkill>,
): Promise<MarketSkill[]> {
  try {
    const updated = await admin.updateSettings({
      marketplace: { skillsEdit: edit },
    } as SettingsPatch)
    return structuredClone(updated.marketplace?.skills ?? [])
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    if (!NO_SKILLS_EDIT_RE.test(message)) throw error
    const current = await admin.getSettings()
    const next = applyListEdit(current.marketplace?.skills ?? [], edit)
    const updated = await admin.updateSettings({
      marketplace: { skills: next },
    } as SettingsPatch)
    return structuredClone(updated.marketplace?.skills ?? [])
  }
}

/** Installs or updates a skill on either local (`LiveSettings`) or remote (`RemoteMarketAdmin`) host. */
export async function installSkillOnHost(input: {
  port: HostRequester
  settings?: LiveSettings
  remoteAdmin?: RemoteMarketAdmin
  source: SkillSource
  agents: 'all' | readonly AgentId[]
  expectedSkillName?: string
  allowReplaceId?: string | null
}): Promise<MarketSkill> {
  const targetAgents = await resolveTargetAgents(input.port, input.agents)

  const checkConflict = (list: readonly MarketSkill[], added: MarketSkill): void => {
    const clash = list.find(
      (existing) =>
        existing.name === added.name &&
        existing.id !== added.id &&
        existing.id !== input.allowReplaceId,
    )
    if (clash) {
      throw new PreviewError('conflict')
    }
  }

  if (input.remoteAdmin) {
    const before = (await input.remoteAdmin.getSettings()).marketplace?.skills ?? []
    if (input.expectedSkillName) {
      const clash = before.find(
        (existing) =>
          existing.name === input.expectedSkillName && existing.id !== input.allowReplaceId,
      )
      if (clash) throw new PreviewError('conflict')
    }
    const added = await input.port.request('market.addSkill', { source: input.source })
    const entry: MarketSkill = { ...added, agents: targetAgents, on: true }
    checkConflict(before, entry)
    await applyRemoteSkillsEdit(input.remoteAdmin, { put: [entry] })
    return entry
  }

  if (!input.settings) {
    throw new PreviewError('operation_restricted')
  }

  let installed!: MarketSkill
  await input.settings.changeInstalledSkill(async (current: SettingsFile) => {
    if (input.expectedSkillName) {
      const clash = current.marketplace.skills.find(
        (existing) =>
          existing.name === input.expectedSkillName && existing.id !== input.allowReplaceId,
      )
      if (clash) throw new PreviewError('conflict')
    }
    const added = await input.port.request('market.addSkill', { source: input.source })
    const entry: MarketSkill = { ...added, agents: targetAgents, on: true }
    checkConflict(current.marketplace.skills, entry)
    installed = entry
    const patch = validateSettingsPatch({ marketplace: { skillsEdit: { put: [entry] } } })
    try {
      return mergeSettings(current, patch)
    } catch (error) {
      if (error instanceof SettingsError) throw new PreviewError('conflict')
      throw error
    }
  })
  return installed
}

/** Removes a non-plugin skill from a local or remote host. */
export async function removeSkillOnHost(input: {
  skillId: string
  settings?: LiveSettings
  remoteAdmin?: RemoteMarketAdmin
}): Promise<void> {
  if (pluginItem(input.skillId)) {
    throw new PreviewError('operation_restricted')
  }
  if (input.remoteAdmin) {
    const before = (await input.remoteAdmin.getSettings()).marketplace?.skills ?? []
    if (!before.some((s) => s.id === input.skillId)) throw new PreviewError('not_found')
    await applyRemoteSkillsEdit(input.remoteAdmin, { remove: [input.skillId] })
    return
  }
  if (!input.settings) {
    throw new PreviewError('operation_restricted')
  }
  await input.settings.mutate((current) => {
    if (!current.marketplace.skills.some((s) => s.id === input.skillId)) {
      throw new PreviewError('not_found')
    }
    const patch = validateSettingsPatch({
      marketplace: { skillsEdit: { remove: [input.skillId] } },
    })
    return mergeSettings(current, patch)
  })
}

/** Installs a community workflow on a local or remote host (with upstream old-host approve fallback). */
export async function installCommunityWorkflowOnHost(
  port: HostRequester,
  listingId: string,
): Promise<WireWorkflowEntry> {
  let entry = await port.request('market.addCommunityWorkflow', {
    id: listingId,
    approve: true,
  })
  if (
    entry.approval === 'pending' &&
    entry.edited !== true &&
    !entry.pending &&
    entry.problems.length === 0 &&
    entry.hash
  ) {
    try {
      entry = await port.request('workflows.approve', {
        workflowId: entry.id,
        hash: entry.hash,
      })
    } catch {
      // Keep the installed workflow waiting for manual review if the file changed in between.
    }
  }
  return entry
}

/** Installs an MCP server entry directly onto a host when its catalog/community listing is offline. */
export async function installFallbackMcpOnHost(input: {
  server: MarketServer
  agents: 'all' | AgentId[]
  values: Record<string, string>
  settings?: LiveSettings
  remoteAdmin?: RemoteMarketAdmin
}): Promise<MarketServer> {
  const entry: MarketServer = {
    ...structuredClone(input.server),
    agents: input.agents,
    on: true,
  }
  const cleanValues = Object.fromEntries(
    Object.entries(input.values).filter(([, value]) => value !== ''),
  )
  if (input.remoteAdmin) {
    const current = (await input.remoteAdmin.getSettings()).marketplace?.mcp ?? []
    if (current.some((s) => s.id !== entry.id && s.name === entry.name)) {
      throw new PreviewError('conflict')
    }
    try {
      await input.remoteAdmin.updateSettings({
        marketplace: { mcpEdit: { put: [entry] } },
      } as SettingsPatch)
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      if (!NO_SKILLS_EDIT_RE.test(message)) throw error
      const next = applyListEdit(current, { put: [entry] })
      await input.remoteAdmin.updateSettings({ marketplace: { mcp: next } } as SettingsPatch)
    }
    if (Object.keys(cleanValues).length > 0) {
      await input.remoteAdmin.setKeys({ serverId: entry.id, values: cleanValues })
    }
    return entry
  }
  if (!input.settings) {
    throw new PreviewError('operation_restricted')
  }
  if (Object.keys(cleanValues).length > 0) {
    throw new PreviewError('operation_restricted')
  }
  await input.settings.mutate((current) => {
    if (current.marketplace.mcp.some((s) => s.id !== entry.id && s.name === entry.name)) {
      throw new PreviewError('conflict')
    }
    const patch = validateSettingsPatch({ marketplace: { mcpEdit: { put: [entry] } } })
    try {
      return mergeSettings(current, patch)
    } catch (error) {
      if (error instanceof SettingsError) throw new PreviewError('conflict')
      throw error
    }
  })
  return entry
}

/**
 * Security-sensitive fingerprint of an inspected plugin preview.
 * Used during multi-host plugin installs to guarantee an additional host's package does not ask
 * for broader permissions, extra servers, a different bundled program, or an unreviewed recall
 * compared to the consent card the user approved.
 */
export function pluginConsentFingerprint(preview: WirePluginInstallPreview): string {
  const perms = [...preview.permissions]
    .map((p) => `${p.permission}|${p.risk}|${p.domain ?? ''}`)
    .sort()
  const servers = [...preview.servers]
    .map((s) => `${s.name}|${s.serverType}|${s.host}|${s.command ?? ''}|${s.risk}`)
    .sort()
  const program = preview.program
    ? `${preview.program.bar ?? ''}|${preview.program.name ?? ''}|${preview.program.fromFolder}|${preview.program.start ?? ''}|${preview.program.hostedBuild ?? ''}`
    : ''
  const required = [...preview.requires]
    .map((entry) => {
      const pkg = entry.plan
      return {
        plugin: entry.plugin,
        state: entry.state,
        perms: pkg
          ? [...pkg.permissions].map((p) => `${p.permission}|${p.risk}|${p.domain ?? ''}`).sort()
          : [],
        servers: pkg
          ? [...pkg.servers]
              .map((s) => `${s.name}|${s.serverType}|${s.host}|${s.command ?? ''}|${s.risk}`)
              .sort()
          : [],
        program: pkg?.program
          ? `${pkg.program.bar ?? ''}|${pkg.program.name ?? ''}|${pkg.program.fromFolder}|${pkg.program.start ?? ''}|${pkg.program.hostedBuild ?? ''}`
          : '',
      }
    })
    .sort((a, b) => a.plugin.localeCompare(b.plugin))
  return JSON.stringify({
    installable: preview.installable,
    refusalReason: preview.refusalReason,
    recall: preview.recall?.id ?? null,
    hasScript: preview.hasScript,
    native: preview.native,
    perms,
    servers,
    program,
    required,
  })
}

export function findInstalledMcpMatch(
  servers: readonly MarketServer[],
  serverId: string,
  spec?: McpSpec | null,
): MarketServer | null {
  const byId = servers.find((s) => s.id === serverId)
  if (byId) return byId
  if (!spec) return null
  const fp = mcpFingerprint(spec)
  return servers.find((s) => mcpFingerprint(s.spec) === fp) ?? null
}

export function localHostName(settings?: LiveSettings): string {
  const configured = settings?.snapshot().remote?.name?.trim()
  if (configured) return sanitizeText(configured, 80) || 'This computer'
  return 'This computer'
}

export function formatErrorReason(error: unknown): string {
  if (error instanceof PreviewError) return error.code
  if (error instanceof Error && error.message.trim().length > 0) {
    return sanitizeText(error.message, MAX_REASON_CHARS)
  }
  return 'request_failed'
}

export function describeNativePluginId(raw: string): NativePluginId | null {
  if (
    raw === 'sh.kettu.remote-desktop' ||
    raw === 'sh.kettu.protocol-bridge' ||
    raw === 'sh.kettu.dynamic-island'
  ) {
    return raw
  }
  return null
}

export function toWireComputerFacts(
  facts: ComputerFacts,
  extra: {
    via: string | null
    generation: number | null
    cachedOnly: boolean
    readError: string | null
  },
): WireComputerFacts {
  return {
    id: facts.id,
    name: facts.name,
    platform: facts.platform,
    thisComputer: facts.thisComputer,
    online: facts.online,
    connecting: facts.connecting,
    lastOnlineAt: facts.lastOnlineAt,
    desktop: facts.desktop,
    owned: facts.owned,
    via: extra.via,
    generation: extra.generation,
    cachedOnly: extra.cachedOnly,
    readError: extra.readError,
  }
}
