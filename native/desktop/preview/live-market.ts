// Live marketplace service for GPUI --live mode. Keeps initial overview strictly local
// (plugins, built-in skills, MCP status/insights) so first paint is instant, while loading
// remote/slow sources (catalog, skills, ownPlugins, community) asynchronously per source
// without blocking local management, search, or shutdown.
import { createRedactor } from '@shared/log/redact'
import type { AgentStatus, HostEvent, McpStatus, McpToolSummary } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { isKettuBuiltinGroup } from '@shared/kettu-builtin'
import {
  communityAbout,
  communityDescription,
  communityName,
  kettuId,
  type CommunityItem,
  type CommunityDirectory,
} from '@shared/market-community'
import {
  DIRECTORY_CURSOR,
  HANDLE,
  type MarketDirectorySort,
  LISTING_ID,
  type MarketRuntimeTier,
  type PublishableKind,
} from '@shared/market-publish'
import {
  displayTitle,
  SKILL_NAME,
  specInputs,
  type AgentOwnPlugin,
  type AgentOwnSkill,
  type BuiltinSkill,
  type BuiltinSkillInfo,
  type CatalogSection,
  type CatalogServer,
  type CatalogSkill,
  type MarketConnection,
  type MarketConnections,
  type MarketKeyState,
  type McpSpec,
  type SkillRepository,
} from '@shared/marketplace'
import type { McpCheck } from '@shared/mcp-discovery'
import {
  changedCount,
  type McpServerInsight,
  type McpToolChanges,
  type McpToolInfo,
} from '@shared/mcp-insight'
import {
  describePermission,
  effectiveSetting,
  missingSettings,
  PLUGIN_ID,
  pluginState,
  pluginText,
  settingDescription,
  settingTitle,
  type InstalledKettuPlugin,
  type PluginSetting,
} from '@shared/plugins'
import {
  isPluginNoticeKind,
  normalizePluginNoticeKinds,
  samePluginNoticeKinds,
  togglePluginNoticeKind,
  PLUGIN_CHANNEL_ID,
  type PluginNoticeKind,
} from '@shared/plugin-channels'
import {
  isMcpImportHandle,
  isMcpManageOperation,
  MarketMcpImport,
  validateMcpPasteText,
  type McpManageOperation,
  type WireMcpImportBlocked,
  type WireMcpImportMode,
  type WireMcpImportResult,
  type WireMcpImportRow,
} from './live-market-import'
import {
  isDiffReviewHandle,
  isSafeMcpNoticeId,
  parseCliAgentsPatch,
  type CliAgentsPatch,
  parseExternalMcpPatch,
  type ExternalMcpPatch,
  MarketMcpLifecycle,
  strictToolName,
  type WireMcpDetail,
  type WireMcpInstance,
  type WireMcpOAuthErrorCode,
  type WireMcpOAuthState,
  type WireMcpSessionState,
  type WireMcpToolDiff,
} from './live-market-mcp'
import {
  isCandidateHandle,
  isPlanHandle,
  isSafeLocalPluginPath,
  isSafeOptionalVersion,
  isSafeRecallId,
  MarketPluginLifecycle,
  normalizeGithubPluginUrl,
  type PluginInspectMeta,
  type PluginInspectTarget,
  type WirePluginDiscoveryResult,
  type WirePluginInstallPreview,
} from './live-market-plugins'
import type { LiveMcpInstall } from './live-mcp-install'
import type { Service, ServiceContext } from './live-services'
import type { LiveNative } from './live-native'
import type { LiveSettings } from './live-settings'
import { MarketAdd, isDesktopMarketKind } from './live-market-add'
import { MarketContributions } from './live-market-contributions'
import { MarketControls } from './live-market-controls'
import { MarketNativeExtensions } from './live-market-nativeext'
import { MarketPublish } from './live-market-publish'
import { MarketServers, type RemoteMarketAdmin } from './live-market-servers'
import { MarketSkills } from './live-market-skills'
import { MarketViews } from './live-market-views'
import { MarketImages } from './live-market-images'
import { MarketSlots, type SlotAppearanceStore } from './live-market-slots'
import { MarketComputers } from './live-market-computers'
import type { RemoteHub } from './live-remote-hub'
import { THOUGHT_TRANSLATE_MAX_CHARS } from '@shared/agent-host'
import { redactMcpPreviewUrl } from '@shared/mcp-terminal'
import { PreviewError, toSafeErrorCode } from './protocol'

export type {
  McpManageOperation,
  WireMcpImportBlocked,
  WireMcpImportMode,
  WireMcpImportResult,
  WireMcpImportRow,
  WireMcpInstance,
  WireMcpOAuthErrorCode,
  WireMcpOAuthState,
  WireMcpSessionState,
  WireMcpToolDiff,
  WirePluginDiscoveryResult,
  WirePluginInstallPreview,
}

const MAX_QUERY_CHARS = 100
const MAX_ID_CHARS = 160
const MAX_TITLE_CHARS = 160
const MAX_DESC_CHARS = 400
const MAX_ABOUT_CHARS = THOUGHT_TRANSLATE_MAX_CHARS
const MAX_SKILL_MD_CHARS = 256 * 1024
const EVENT_COALESCE_MS = 500

const MARKET_KINDS = new Set(['all', 'plugins', 'skills', 'mcp', 'workflows'] as const)
export type MarketKindFilter = 'all' | 'plugins' | 'skills' | 'mcp' | 'workflows'

const DETAIL_KINDS = new Set([
  'mcp',
  'plugin',
  'skill',
  'builtin-skill',
  'community',
  'builtin-kettu',
] as const)
export type MarketDetailKind =
  'mcp' | 'plugin' | 'skill' | 'builtin-skill' | 'community' | 'builtin-kettu'

const DISCOVER_SOURCES = new Set(['all', 'catalog', 'skills', 'ownPlugins', 'community'] as const)
export type DiscoverSourceTarget = 'all' | 'catalog' | 'skills' | 'ownPlugins' | 'community'
export type RemoteSource = 'catalog' | 'skills' | 'ownPlugins' | 'community'
export type DiscoverMode = 'cached' | 'refresh'
export type RemoteSourceState = 'idle' | 'loading' | 'ready' | 'error' | 'disabled'

const OVERVIEW_KEYS = new Set(['action', 'refresh'])
const DISCOVER_KEYS = new Set(['action', 'source', 'mode'])
const SEARCH_KEYS = new Set(['action', 'query', 'kind'])
const DETAIL_KEYS = new Set(['action', 'kind', 'id'])
const SET_PLUGIN_ENABLED_KEYS = new Set(['action', 'pluginId', 'enabled'])
const redactDescription = createRedactor()
const CHANNEL_KINDS_KEYS = new Set(['action', 'pluginId', 'channel', 'kinds'])
const CHANNEL_KEYS = new Set(['action', 'pluginId', 'channel', 'kind', 'enabled'])
const DISCOVER_PLUGINS_KEYS = new Set(['action', 'sourceKind', 'url', 'path'])
const INSPECT_PLUGIN_KEYS = new Set(['action', 'listingId', 'source', 'meta'])
const INSPECT_SOURCE_KETTU_KEYS = new Set(['kind', 'id'])
const INSPECT_SOURCE_GITHUB_KEYS = new Set(['kind', 'url'])
const INSPECT_SOURCE_LOCAL_KEYS = new Set(['kind', 'path'])
const INSPECT_SOURCE_CANDIDATE_KEYS = new Set(['kind', 'handle'])
const INSPECT_META_KEYS = new Set(['publisher', 'official', 'title'])
const INSTALL_PLUGIN_KEYS = new Set([
  'action',
  'handle',
  'listingId',
  'version',
  'acceptRecall',
  'includeRequired',
  'confirm',
])
const DISCARD_PLAN_KEYS = new Set(['action', 'handle'])
const UNINSTALL_PLUGIN_KEYS = new Set(['action', 'pluginId', 'version', 'undoable', 'confirm'])
const RESTORE_PLUGIN_KEYS = new Set(['action', 'pluginId'])
const CHECK_MCP_KEYS = new Set(['action', 'serverId'])
const RECONNECT_SESSION_MCP_KEYS = new Set(['action', 'serverId'])
const ACCEPT_MCP_TOOLS_KEYS = new Set(['action', 'serverId', 'handle', 'names', 'confirm'])
const RETRY_BUILTIN_MCP_KEYS = new Set(['action'])
const CONNECT_MCP_OAUTH_KEYS = new Set(['action', 'serverId'])
const REOPEN_MCP_OAUTH_KEYS = new Set(['action', 'serverId'])
const CANCEL_MCP_OAUTH_KEYS = new Set(['action', 'serverId'])
const DISCONNECT_MCP_OAUTH_KEYS = new Set(['action', 'serverId', 'confirm'])
const PREVIEW_MCP_KEYS = new Set(['action', 'text'])
const DISCOVER_MCP_KEYS = new Set(['action', 'confirmed'])
const ADD_MCP_KEYS = new Set(['action', 'handle', 'confirmed'])
const MANAGE_MCP_KEYS = new Set(['action', 'handle', 'operation', 'confirmed'])
const MANUAL_MCP_KEYS = new Set(['action'])
const DISCARD_MCP_KEYS = new Set(['action'])

const SAFE_KETTU_ORIGIN = /^@[a-z0-9][a-z0-9-]{0,31}\/[a-z0-9][a-z0-9._-]{0,63}$/
const SAFE_MCP_ID = /^[A-Za-z0-9._:/@-]{1,160}$/

type DirectoryScope = {
  q?: string
  sort?: MarketDirectorySort
  kind?: PublishableKind
  runtimeTier?: MarketRuntimeTier
  publisher?: string
  category?: string
  cursor?: string
  refresh?: boolean
}

function directoryScope(data: Record<string, unknown>): DirectoryScope {
  const { q, kind, sort, runtimeTier, publisher, category, cursor, refresh } = data
  if (
    Object.keys(data).some(
      (k) =>
        ![
          'action',
          'q',
          'kind',
          'sort',
          'runtimeTier',
          'publisher',
          'category',
          'cursor',
          'refresh',
        ].includes(k),
    )
  ) {
    throw new PreviewError('unexpected_field')
  }
  if (
    (q !== undefined &&
      (typeof q !== 'string' || !q.trim() || q.length > MAX_QUERY_CHARS || hasForbiddenChars(q))) ||
    (sort !== undefined && sort !== 'popular' && sort !== 'recent' && sort !== 'official') ||
    (kind !== undefined && !isDesktopMarketKind(kind)) ||
    (publisher !== undefined && (typeof publisher !== 'string' || !HANDLE.test(publisher))) ||
    (category !== undefined &&
      (typeof category !== 'string' || !/^[a-z0-9][a-z0-9_-]{0,63}$/i.test(category))) ||
    (cursor !== undefined && (typeof cursor !== 'string' || !DIRECTORY_CURSOR.test(cursor))) ||
    (runtimeTier !== undefined && runtimeTier !== 1 && runtimeTier !== 2 && runtimeTier !== 3) ||
    (refresh !== undefined && typeof refresh !== 'boolean')
  ) {
    throw new PreviewError('invalid_request')
  }
  return {
    ...(q ? { q: q.trim() } : {}),
    ...(kind ? { kind } : {}),
    ...(sort ? { sort } : {}),
    ...(runtimeTier ? { runtimeTier } : {}),
    ...(publisher ? { publisher } : {}),
    ...(category ? { category } : {}),
    ...(cursor ? { cursor } : {}),
    ...(refresh ? { refresh } : {}),
  }
}

function projectCommunityPage(res: CommunityDirectory, locale: string, images: MarketImages) {
  if (!res || !Array.isArray(res.items)) throw new PreviewError('request_failed')
  const projectItems = (items: CommunityItem[]) =>
    (Array.isArray(items) ? items : [])
      .map((item) => projectCommunityItem(item, locale, images))
      .filter((item) => item !== null)
  const items = projectItems(res.items)
  return {
    items,
    yours: projectItems(res.yours),
    signedIn: res.signedIn === true,
    next: res.next && DIRECTORY_CURSOR.test(res.next) ? res.next : null,
    total:
      items.length === res.items.length &&
      typeof res.total === 'number' &&
      Number.isSafeInteger(res.total) &&
      res.total >= 0
        ? res.total
        : null,
    hasMore: Boolean(res.next),
    hasError: Boolean(res.error),
    personalError: res.personalError === true,
  }
}

type ParsedRequest =
  | { action: 'communityPage'; scope: DirectoryScope }
  | { action: 'translateListing'; text: string; language: string }
  | { action: 'overview'; refresh: boolean }
  | { action: 'discover'; source: DiscoverSourceTarget; mode: DiscoverMode }
  | { action: 'search'; query: string; kind: MarketKindFilter }
  | { action: 'detail'; kind: MarketDetailKind; id: string }
  | { action: 'setPluginEnabled'; pluginId: string; enabled: boolean }
  | { action: 'getPluginChannels' }
  | {
      action: 'setPluginChannelKinds'
      pluginId: string
      channel: string
      kinds: PluginNoticeKind[]
    }
  | {
      action: 'setPluginChannel'
      pluginId: string
      channel: string
      kind: PluginNoticeKind
      enabled: boolean
    }
  | { action: 'discoverPlugins'; sourceKind: 'github'; url: string }
  | { action: 'discoverPlugins'; sourceKind: 'local'; path: string }
  | { action: 'inspectPlugin'; target: PluginInspectTarget; meta?: PluginInspectMeta }
  | {
      action: 'installPlugin'
      handle: string
      listingId?: string | null
      version?: string | null
      acceptRecall?: string | null
      includeRequired?: boolean
    }
  | { action: 'discardPluginPlan'; handle?: string }
  | {
      action: 'uninstallPlugin'
      pluginId: string
      version?: string | null
      undoable?: boolean
    }
  | { action: 'restorePlugin'; pluginId: string }
  | { action: 'checkMcpServer'; serverId: string }
  | { action: 'reconnectSessionMcp'; serverId: string }
  | { action: 'acceptMcpTools'; serverId: string; handle: string; names: string[] }
  | { action: 'retryBuiltinMcp' }
  | { action: 'connectMcpOAuth'; serverId: string }
  | { action: 'reopenMcpOAuth'; serverId: string }
  | { action: 'cancelMcpOAuth'; serverId: string }
  | { action: 'disconnectMcpOAuth'; serverId: string }
  | { action: 'previewMcp'; text: string }
  | { action: 'discoverMcp' }
  | { action: 'addMcp'; handle: string }
  | { action: 'manageMcp'; handle: string; operation: McpManageOperation }
  | { action: 'manualMcp' }
  | { action: 'mcpDiscoveryNotice' | 'externalMcpStatus' | 'rotateExternalToken' | 'builtinAgents' }
  | { action: 'dismissMcpNotice'; id: string }
  | { action: 'updateExternalMcp'; patch: ExternalMcpPatch }
  | { action: 'updateCliAgents'; patch: CliAgentsPatch }
  | { action: 'discardMcp' }

export interface WireCatalogServer {
  id: string
  title: string
  publisher: string
  official: boolean
  description: string
  version: string
  updated: string | null
  brand: string | null
  transport: 'http' | 'sse' | 'stdio' | 'node-stdio'
  requiresAuth: boolean
  requiredInputsCount: number
  hasSecretInputs: boolean
}

export interface WireCatalogSection {
  id: string
  items: WireCatalogServer[]
}

export interface WireCatalogSkill {
  id: string
  name: string
  title: string
  description: string
  publisher: string
  official: boolean
  trust: 'official' | 'verified' | 'community'
  category: string | null
  version: string | null
  license: string | null
  allowedToolsCount: number
}

export interface WireSkillRepository {
  id: string
  publisher: string
  trust: 'official' | 'verified' | 'community'
  category: string | null
  read: boolean
  hasError: boolean
  stale: boolean
}

export interface WireBuiltinSkill {
  name: string
  title: string
  description: string
  enabled: boolean
  group: string | null
  disabledByGroup: boolean
}

export interface WireAgentOwnSkill {
  agentId: string
  name: string
  title: string
  description: string
  enabled: boolean
  fromPlugin: boolean
}

export interface WireCommunityItem {
  id: string
  installedId?: string
  handle: string
  slug: string
  name: string
  description: string
  kind: CommunityItem['kind']
  official: boolean
  version: string | null
  installs: number | null
  updatedAt: string
  category: string | null
  tags: string[]
  runtimeTier: 'declarative' | 'sandbox' | 'native' | null
  visibility: 'public' | 'private' | 'unlisted'
  stepsCount: number
  addsLabels: string[]
}

export interface WirePluginPermission {
  permission: string
  risk: 'normal' | 'caution' | 'high'
  isNetwork: boolean
}

interface WireNotificationChannel {
  id: string
  description?: string
  title: string
  kinds: PluginNoticeKind[]
}

export interface WireInstalledPlugin {
  channels: WireNotificationChannel[]
  id: string
  name: string
  title: string
  description: string
  version: string | null
  author: string | null
  license: string | null
  sourceKind: 'kettu' | 'github' | 'local'
  origin: string | null
  development: boolean
  enabled: boolean
  state: ReturnType<typeof pluginState>
  scriptState: 'idle' | 'active' | 'disabled' | null
  status: string | null
  native: boolean
  hasScript: boolean
  hasUpdate: boolean
  hasHeldUpdate: boolean
  hasUpdateError: boolean
  hasPrevious: boolean
  skillsCount: number
  serversCount: number
  workflowsCount: number
  commandsCount: number
  rolesCount: number
  themesCount: number
  templatesCount: number
  toolsCount: number
  missingSettingsCount: number
  secretsSetCount: number
  permissions: WirePluginPermission[]
  toolAgents: 'all' | string[]
  keptSkillIds: string[]
  keptServerIds: string[]
  keptWorkflowIds: string[]
  activeMemoryLayers: string[]
}

export interface WireAgentOwnPlugin {
  id: string
  harness: 'claude-code' | 'codex'
  agentId: string
  version: string | null
  scope: 'user' | 'project' | 'local'
  enabled: boolean
}

export interface WireBuiltinMcpTool {
  name: string
  description: string
  group: string
  asks: boolean
  off: boolean
  readOnly: boolean
  locked: boolean
  bytes: number
  alwaysLoad: boolean
  core: boolean
}

export interface WireBuiltinMcpAgent {
  id: string
  name: string
  runs: boolean
  active: boolean | null
  mcpHttp: boolean
}

export interface WireBuiltinMcpPlace {
  agentId: string
  exists: boolean
  listCommand: string | null
}

export interface WireBuiltinMcp {
  name: string
  title: string
  running: boolean
  hasError: boolean
  toolsCount: number
  activeToolsCount: number
  tools: WireBuiltinMcpTool[]
  places: WireBuiltinMcpPlace[]
  externalEnabled: boolean
  disabledGroups: string[]
  disabledTools: string[]
  offAgents: string[]
}

export interface WireMcpAgentCost {
  agentId: string
  carry: 'full' | 'names' | 'gateway'
  tokens: number
}

export interface WireMcpToolInfo {
  name: string
  summary: string
  bytes: number
  tags: ('read-only' | 'changes' | 'deletes')[]
  off: boolean
  change: 'added' | 'changed' | null
  held: boolean
}

export interface WireMcpServerStatus {
  serverId: string
  name: string
  title: string
  runState: 'running' | 'idle' | 'starting' | 'needs-sign-in' | 'by-agent' | 'error'
  instances: number
  toolsCount: number | null
  activeToolsCount: number | null
  connectionState: 'connected' | 'disconnected' | 'needs-reconnect' | 'error' | null
  checkState: 'checking' | 'connected' | 'needs-sign-in' | 'project-only' | 'error' | null
  checkReason: string | null
  pendingToolChanges: number
  keysSetCount: number
  agents: WireMcpAgentCost[]
}

export interface WireRemoteStates {
  catalog: RemoteSourceState
  skills: RemoteSourceState
  ownPlugins: RemoteSourceState
  community: RemoteSourceState
}

export interface WireCatalogData {
  sections: WireCatalogSection[]
  fetchedAt: number | null
  stale: boolean
  hasError: boolean
}

export interface WireRemoteSkillsData {
  catalog: WireCatalogSkill[]
  repositories: WireSkillRepository[]
  own: WireAgentOwnSkill[]
  stale: boolean
  hasError: boolean
}

export interface WireCommunityData {
  personalError: boolean
  next: string | null
  total: number | null
  featured: WireCommunityItem[]
  featuredError: boolean
  signedIn: boolean
  items: WireCommunityItem[]
  yours: WireCommunityItem[]
  hasMore: boolean
  hasError: boolean
}

export interface WireOwnPluginsData {
  own: WireAgentOwnPlugin[]
  ownHasError: boolean
}

export interface WireMarketOverview {
  action: 'overview'
  generatedAt: number
  cloudEnabled: boolean
  signedIn: boolean
  remote: WireRemoteStates
  catalog: WireCatalogData
  skills: {
    catalog: WireCatalogSkill[]
    repositories: WireSkillRepository[]
    builtin: WireBuiltinSkill[]
    own: WireAgentOwnSkill[]
    stale: boolean
    hasError: boolean
  }
  community: WireCommunityData
  plugins: {
    installed: WireInstalledPlugin[]
    own: WireAgentOwnPlugin[]
    hasError: boolean
    ownHasError: boolean
  }
  mcp: {
    builtin: WireBuiltinMcp | null
    servers: WireMcpServerStatus[]
    hasError: boolean
    insightHasError: boolean
  }
}

export interface WireDiscoverAck {
  action: 'discover'
  started: boolean
  remote: WireRemoteStates
}

export interface WireMarketSearch {
  action: 'search'
  query: string
  kind: MarketKindFilter
  mcp: WireCatalogServer[]
  community: WireCommunityItem[]
  next: string | null
  total: number | null
  mcpHasError: boolean
  communityHasError: boolean
}

export interface WirePluginSettingSummary {
  key: string
  type: PluginSetting['type']
  title: string
  description: string
  required: boolean
  isSet: boolean
}

export type WireMarketDetailPayload =
  | {
      kind: 'plugin'
      plugin: WireInstalledPlugin
      skillNames: string[]
      serverNames: string[]
      commandNames: string[]
      roleNames: string[]
      workflowNames: string[]
      themeNames: string[]
      templateNames: string[]
      toolNames: string[]
      settings: WirePluginSettingSummary[]
      warningsCount: number
    }
  | WireMcpDetail<WireMcpServerStatus, WireMcpToolInfo>
  | {
      kind: 'skill' | 'builtin-skill'
      name: string
      title: string
      description: string
      markdownPreview: string
      files: { name: string; size: number }[]
      truncated: boolean
    }
  | {
      kind: 'community'
      state: 'listed' | 'taken-down' | 'gone'
      item: WireCommunityItem | null
      about: string | null
      screenshotCount?: number
      adds: { label: string; items: string[] }[]
      hasServer: boolean
      hasBundle: boolean
      canPreviewInstall: boolean
    }
  | {
      kind: 'builtin-kettu'
      builtin: WireBuiltinMcp
    }

export interface WireMarketDetail {
  action: 'detail'
  kind: MarketDetailKind
  id: string
  missing: boolean
  detail: WireMarketDetailPayload | null
}

export interface WirePluginToggleResult {
  action: 'setPluginEnabled'
  plugin: WireInstalledPlugin
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasForbiddenChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function optTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function isRealAgent(agentId: unknown): agentId is string {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) !== 'fake-agent'
}

// Strip URLs, emails and control characters from free-form metadata.
function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  let clean = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/gu, ' ')
    .replace(/[a-z][a-z0-9+.-]*:\/\/\S+/gi, '[link]')
    .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, '[redacted]')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > maxLen) {
    clean =
      clean
        .slice(0, maxLen - 1)
        .replace(/[\ud800-\udbff]$/u, '')
        .trimEnd() + '…'
  }
  return clean
}

function documentLink(raw: string) {
  if (!/^https?:\/\//i.test(raw) || redactMcpPreviewUrl(raw) !== raw) return '[link]'
  return raw
}

function sanitizeMultilineText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  let clean = value
    .replace(/\r\n/g, '\n')
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/gu, '')
    .replace(/[a-z][a-z0-9+.-]*:\/\/\S+/gi, documentLink)
    .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, '[redacted]')
    .trim()
  if (clean.length > maxLen) {
    clean =
      clean
        .slice(0, maxLen - 1)
        .replace(/[\ud800-\udbff]$/u, '')
        .trimEnd() + '…'
  }
  return clean
}

function safeTokenLabel(value: unknown, maxLen = 80): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen) return null
  if (hasForbiddenChars(trimmed) || trimmed.includes('://')) return null
  return trimmed
}

function safeDateString(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > 40 || !/^[0-9T:.Z+-]+$/.test(trimmed)) return null
  return trimmed
}

function safeRelativeFileName(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim().replaceAll('\\', '/')
  if (
    !trimmed ||
    trimmed.length > 160 ||
    hasForbiddenChars(trimmed) ||
    trimmed.startsWith('/') ||
    /^[A-Za-z]:/.test(trimmed) ||
    trimmed.split('/').some((part) => part === '' || part === '.' || part === '..')
  ) {
    return null
  }
  return trimmed
}

function projectRuntimeTier(tier: MarketRuntimeTier | undefined): WireCommunityItem['runtimeTier'] {
  if (tier === 1) return 'declarative'
  if (tier === 2) return 'sandbox'
  if (tier === 3) return 'native'
  return null
}

function projectTransport(spec: McpSpec | undefined): WireCatalogServer['transport'] {
  if (!spec || typeof spec !== 'object') return 'stdio'
  if (spec.type === 'http') {
    return spec.transport === 'sse' ? 'sse' : 'http'
  }
  return spec.runtime === 'node' ? 'node-stdio' : 'stdio'
}

function projectCatalogServer(server: CatalogServer): WireCatalogServer | null {
  if (!server || typeof server.id !== 'string' || !SAFE_MCP_ID.test(server.id)) return null
  const inputs = server.spec ? specInputs(server.spec) : []
  return {
    id: server.id,
    title: sanitizeText(server.title, MAX_TITLE_CHARS) || server.id,
    publisher: sanitizeText(server.publisher, 80) || 'MCP Registry',
    official: server.official === true,
    description: sanitizeText(server.description, MAX_DESC_CHARS),
    version: safeTokenLabel(server.version, 48) ?? '',
    updated: safeDateString(server.updated),
    brand: safeTokenLabel(server.brand, 40),
    transport: projectTransport(server.spec),
    requiresAuth: server.spec?.type === 'http' && server.spec.oauth !== undefined,
    requiredInputsCount: inputs.filter((item) => item.required).length,
    hasSecretInputs: inputs.some((item) => item.secret),
  }
}

function projectCatalogSection(section: CatalogSection): WireCatalogSection | null {
  const id = safeTokenLabel(section.id, 40)
  if (!id) return null
  const items = (Array.isArray(section.items) ? section.items : [])
    .map(projectCatalogServer)
    .filter((item): item is WireCatalogServer => item !== null)
  return { id, items }
}

function projectCatalogSkill(skill: CatalogSkill): WireCatalogSkill | null {
  const id = safeTokenLabel(skill.id, MAX_ID_CHARS)
  const name = safeTokenLabel(skill.name, 80)
  if (!id || !name) return null
  const trust: WireCatalogSkill['trust'] =
    skill.trust === 'official' || skill.trust === 'verified' || skill.trust === 'community'
      ? skill.trust
      : skill.official
        ? 'official'
        : 'community'
  return {
    id,
    name,
    title: sanitizeText(displayTitle(name), MAX_TITLE_CHARS) || name,
    description: sanitizeText(skill.description, MAX_DESC_CHARS),
    publisher: sanitizeText(skill.publisher, 80) || 'Community',
    official: skill.official === true || trust === 'official',
    trust,
    category: safeTokenLabel(skill.category, 40),
    version: safeTokenLabel(skill.version, 48),
    license: safeTokenLabel(skill.license, 48),
    allowedToolsCount: Array.isArray(skill.allowedTools) ? skill.allowedTools.length : 0,
  }
}

function projectSkillRepo(repo: SkillRepository): WireSkillRepository | null {
  const id = safeTokenLabel(repo.id, 120)
  if (!id) return null
  const trust: WireSkillRepository['trust'] =
    repo.trust === 'official' || repo.trust === 'verified' ? repo.trust : 'community'
  return {
    id,
    publisher: sanitizeText(repo.publisher, 80) || id,
    trust,
    category: safeTokenLabel(repo.category, 40),
    read: repo.read === true,
    hasError: Boolean(repo.error),
    stale: repo.stale === true,
  }
}

function projectBuiltinSkill(skill: BuiltinSkill | BuiltinSkillInfo): WireBuiltinSkill | null {
  const name = safeTokenLabel(skill.name, 80)
  if (!name) return null
  return {
    name,
    title: sanitizeText(displayTitle(name), MAX_TITLE_CHARS) || name,
    description: sanitizeText(skill.description, MAX_DESC_CHARS),
    enabled: skill.enabled !== false,
    group: safeTokenLabel(skill.group, 40),
    disabledByGroup: skill.disabledByGroup === true,
  }
}

function projectAgentOwnSkill(skill: AgentOwnSkill): WireAgentOwnSkill | null {
  if (!isRealAgent(skill.agentId)) return null
  const name = safeTokenLabel(skill.name, 80)
  if (!name) return null
  return {
    agentId: skill.agentId,
    name,
    title: sanitizeText(displayTitle(name), MAX_TITLE_CHARS) || name,
    description: sanitizeText(skill.description, MAX_DESC_CHARS),
    enabled: skill.enabled === true,
    fromPlugin: Boolean(skill.plugin),
  }
}

function projectCommunityItem(
  item: CommunityItem,
  locale: string,
  images?: MarketImages,
): WireCommunityItem | null {
  if (!item || typeof item.id !== 'string' || !LISTING_ID.test(item.id)) return null
  const handle =
    typeof item.handle === 'string' && HANDLE.test(item.handle) ? item.handle : 'community'
  const slug = safeTokenLabel(item.slug, 80) ?? item.id
  const kind = item.kind === 'plugin' || isDesktopMarketKind(item.kind) ? item.kind : null
  if (!kind) return null
  images?.recordCommunityItem(item)
  const visibility =
    item.visibility === 'public' || item.visibility === 'private' || item.visibility === 'unlisted'
      ? item.visibility
      : 'public'
  const tags = Array.isArray(item.tags)
    ? item.tags.map((tag) => safeTokenLabel(tag, 32)).filter((tag): tag is string => tag !== null)
    : []
  const addsLabels = Array.isArray(item.adds)
    ? item.adds

        .map((group) => safeTokenLabel(group.label, 32))
        .filter((label): label is string => label !== null)
    : []
  return {
    id: item.id,
    handle,
    slug,
    name: sanitizeText(communityName(item, locale), MAX_TITLE_CHARS) || slug,
    description: sanitizeText(communityDescription(item, locale) ?? '', MAX_DESC_CHARS),
    kind,
    official: item.official === true,
    version: safeTokenLabel(item.version, 48),
    installs:
      typeof item.installs === 'number' && Number.isSafeInteger(item.installs) && item.installs >= 0
        ? item.installs
        : null,
    updatedAt: safeDateString(item.updatedAt) ?? '',
    category: safeTokenLabel(item.category, 40),
    tags,
    runtimeTier: projectRuntimeTier(item.runtimeTier),
    visibility,
    stepsCount: Array.isArray(item.steps) ? item.steps.length : 0,
    addsLabels,
  }
}

function projectPluginPermissions(raw: readonly string[] | undefined): WirePluginPermission[] {
  if (!Array.isArray(raw)) return []
  const out: WirePluginPermission[] = []
  for (const entry of raw) {
    if (typeof entry !== 'string') continue
    const info = describePermission(entry)
    if (!info) continue
    out.push({
      permission: info.permission,
      risk: info.risk,
      isNetwork: info.permission.startsWith('network:'),
    })
  }
  return out
}

function projectChannels(plugin: InstalledKettuPlugin, locale: string): WireNotificationChannel[] {
  const result: WireNotificationChannel[] = []
  const channels = plugin.contents.channels
  if (!Array.isArray(channels)) return result
  for (const { id, title, description } of channels) {
    if (typeof id !== 'string' || !PLUGIN_CHANNEL_ID.test(id)) continue
    const raw = plugin.channelKinds?.[id]
    const kinds = Array.isArray(raw) ? [...new Set(raw.filter(isPluginNoticeKind))] : []
    const text = sanitizeText(
      redactDescription(pluginText(description ?? {}, '', locale)),
      MAX_DESC_CHARS,
    )
    result.push({
      id,
      ...(text ? { description: text } : {}),
      title: sanitizeText(pluginText(title ?? {}, id, locale), MAX_TITLE_CHARS) || id,
      kinds,
    })
  }
  return result
}

function projectInstalledPlugin(
  plugin: InstalledKettuPlugin,
  locale: string,
  images?: MarketImages,
): WireInstalledPlugin | null {
  if (!plugin || typeof plugin.id !== 'string' || !PLUGIN_ID.test(plugin.id)) return null
  const c = plugin.contents
  if (!c || typeof c !== 'object') return null
  images?.recordInstalledPlugin(plugin)
  const name = safeTokenLabel(c.name, 80) ?? plugin.id
  const rawTitle = pluginText(c.titles ?? {}, c.title || name, locale)
  const rawDesc = pluginText(c.descriptions ?? {}, c.description || '', locale)
  const sourceKind: WireInstalledPlugin['sourceKind'] =
    plugin.source?.kind === 'kettu' ||
    plugin.source?.kind === 'github' ||
    plugin.source?.kind === 'local'
      ? plugin.source.kind
      : 'local'
  const origin =
    sourceKind === 'kettu' &&
    typeof plugin.origin === 'string' &&
    SAFE_KETTU_ORIGIN.test(plugin.origin)
      ? plugin.origin
      : null
  const scriptState =
    plugin.scriptState === 'idle' ||
    plugin.scriptState === 'active' ||
    plugin.scriptState === 'disabled'
      ? plugin.scriptState
      : null
  const toolAgents: 'all' | string[] =
    plugin.toolAgents === undefined || plugin.toolAgents === 'all'
      ? 'all'
      : Array.isArray(plugin.toolAgents)
        ? plugin.toolAgents.filter(isRealAgent)
        : 'all'
  const status = plugin.status ? sanitizeText(plugin.status, 120) || null : null

  return {
    id: plugin.id,
    name,
    title: sanitizeText(rawTitle, MAX_TITLE_CHARS) || name,
    channels: projectChannels(plugin, locale),
    description: sanitizeText(rawDesc, MAX_DESC_CHARS),
    version: safeTokenLabel(c.version, 48),
    author: sanitizeText(c.author, 80) || null,
    license: safeTokenLabel(c.license, 48),
    sourceKind,
    origin,
    development: plugin.development === true,
    enabled: plugin.enabled === true,
    state: pluginState(plugin),
    scriptState,
    status,
    native: c.native === true,
    hasScript: c.script !== null && c.script !== undefined,
    hasUpdate: Boolean(plugin.availableUpdate),
    hasHeldUpdate: Boolean(plugin.held),
    hasUpdateError: Boolean(plugin.updateError),
    hasPrevious: Boolean(plugin.previous),
    skillsCount: Array.isArray(c.skills) ? c.skills.length : 0,
    serversCount: Array.isArray(c.servers) ? c.servers.length : 0,
    workflowsCount: Array.isArray(c.workflows) ? c.workflows.length : 0,
    commandsCount: Array.isArray(c.commands) ? c.commands.length : 0,
    rolesCount: Array.isArray(c.roles) ? c.roles.length : 0,
    themesCount: Array.isArray(c.themes) ? c.themes.length : 0,
    templatesCount: Array.isArray(c.templates) ? c.templates.length : 0,
    toolsCount: Array.isArray(c.tools) ? c.tools.length : 0,
    missingSettingsCount: missingSettings(plugin).length,
    secretsSetCount: Array.isArray(plugin.secretsSet) ? plugin.secretsSet.length : 0,
    permissions: projectPluginPermissions(c.permissions),
    toolAgents,
    keptSkillIds: Array.isArray(plugin.kept?.skills)
      ? plugin.kept.skills

          .map((id) => safeTokenLabel(id, MAX_ID_CHARS))
          .filter((id): id is string => id !== null)
      : [],
    keptServerIds: Array.isArray(plugin.kept?.servers)
      ? plugin.kept.servers

          .map((id) => safeTokenLabel(id, MAX_ID_CHARS))
          .filter((id): id is string => id !== null)
      : [],
    keptWorkflowIds: Array.isArray(plugin.kept?.workflows)
      ? plugin.kept.workflows

          .map((id) => safeTokenLabel(id, MAX_ID_CHARS))
          .filter((id): id is string => id !== null)
      : [],
    activeMemoryLayers: Array.isArray(plugin.activeMemoryLayers)
      ? plugin.activeMemoryLayers.filter(
          (layer): layer is 'global' | 'project' | 'bot' =>
            layer === 'global' || layer === 'project' || layer === 'bot',
        )
      : [],
  }
}

function projectPluginSetting(
  setting: PluginSetting,
  plugin: InstalledKettuPlugin,
  locale: string,
): WirePluginSettingSummary | null {
  const key = safeTokenLabel(setting.key, 64)
  if (!key) return null
  let isSet: boolean
  if (setting.type === 'secret') {
    isSet = (plugin.secretsSet ?? []).includes(setting.key)
  } else if (setting.type === 'boolean') {
    isSet = effectiveSetting(setting, plugin.values?.[setting.key]) === true
  } else {
    const val = effectiveSetting(setting, plugin.values?.[setting.key])
    isSet = typeof val === 'string' && val.trim().length > 0
  }
  return {
    key,
    type: setting.type,
    title: sanitizeText(settingTitle(setting, locale), 80) || key,
    description: sanitizeText(settingDescription(setting, locale), 200),
    required: setting.required === true,
    isSet,
  }
}

function projectOwnPlugin(plugin: AgentOwnPlugin): WireAgentOwnPlugin | null {
  if (!isRealAgent(plugin.agentId)) return null
  const id = safeTokenLabel(plugin.id, MAX_ID_CHARS)
  if (!id) return null
  if (plugin.harness !== 'claude-code' && plugin.harness !== 'codex') return null
  const scope: WireAgentOwnPlugin['scope'] =
    plugin.scope === 'user' || plugin.scope === 'project' || plugin.scope === 'local'
      ? plugin.scope
      : 'user'
  return {
    id,
    harness: plugin.harness,
    agentId: plugin.agentId,
    version: safeTokenLabel(plugin.version, 48),
    scope,
    enabled: plugin.enabled === true,
  }
}

function projectBuiltinTool(tool: McpToolSummary): WireBuiltinMcpTool | null {
  const name = safeTokenLabel(tool.name, 80)
  const group = safeTokenLabel(tool.group, 40)
  if (!name || !group) return null
  return {
    name,
    description: sanitizeText(tool.description, 240),
    group,
    asks: tool.asks === true,
    off: tool.off === true,
    readOnly: tool.readOnly === true,
    locked: tool.locked === true,
    bytes: nonNegInt(tool.bytes),
    alwaysLoad: tool.alwaysLoad === true,
    core: tool.core === true,
  }
}

interface BuiltinKettuSettingsSlice {
  disabledGroups?: readonly string[]
  disabledTools?: readonly string[]
  off?: readonly string[]
}

function projectBuiltinMcp(
  status: McpStatus | null,
  kettu?: BuiltinKettuSettingsSlice | null,
): WireBuiltinMcp | null {
  if (!status || !Array.isArray(status.servers)) return null
  const server = status.servers.find((s) => s.builtIn) ?? status.servers[0]
  if (!server) return null
  const tools = (Array.isArray(server.tools) ? server.tools : [])
    .map(projectBuiltinTool)
    .filter((tool): tool is WireBuiltinMcpTool => tool !== null)
  const places: WireBuiltinMcpPlace[] = (Array.isArray(status.places) ? status.places : [])
    .filter((place) => isRealAgent(place.agentId))
    .map((place) => ({
      agentId: place.agentId,
      exists: place.exists === true,
      listCommand: safeTokenLabel(place.listCommand, 32),
    }))
  const disabledGroups = Array.isArray(kettu?.disabledGroups)
    ? kettu.disabledGroups.filter((g): g is string => isKettuBuiltinGroup(g))
    : []
  const disabledTools = Array.isArray(kettu?.disabledTools)
    ? kettu.disabledTools
        .map((name) => safeTokenLabel(name, 80))
        .filter((name): name is string => name !== null)
    : []
  const offAgents = Array.isArray(kettu?.off)
    ? kettu.off.filter((id): id is string => isRealAgent(id))
    : []
  return {
    name: safeTokenLabel(server.name, 40) ?? 'kettu',
    title: sanitizeText(server.title, 80) || 'Oinas',
    running: server.running === true,
    hasError: Boolean(server.error),
    toolsCount: tools.length,
    activeToolsCount: tools.filter((t) => !t.off).length,
    tools,
    places,
    externalEnabled: status.external?.enabled === true,
    disabledGroups,
    disabledTools,
    offAgents,
  }
}

function projectBuiltinAgent(status: AgentStatus): WireBuiltinMcpAgent | null {
  if (
    !status ||
    !isRealAgent(status.id) ||
    status.registered === false ||
    status.disabled ||
    status.hidden ||
    status.uninstalled
  ) {
    return null
  }
  const notInstalled =
    status.state === 'not-installed' || (status.package && !status.package.installed)
  if (notInstalled) return null
  return {
    id: status.id,
    name: sanitizeText(status.name, 80) || status.id,
    runs: status.kettuServer?.runs !== false,
    active: typeof status.kettuServer?.active === 'boolean' ? status.kettuServer.active : null,
    mcpHttp: status.capabilities?.mcpHttp !== false,
  }
}

function projectMcpTool(tool: McpToolInfo): WireMcpToolInfo | null {
  const name = strictToolName(tool.name)
  if (!name) return null
  const tags = Array.isArray(tool.tags)
    ? tool.tags.filter(
        (tag): tag is 'read-only' | 'changes' | 'deletes' =>
          tag === 'read-only' || tag === 'changes' || tag === 'deletes',
      )
    : []
  return {
    name,
    summary: sanitizeText(tool.summary, 240),
    bytes: nonNegInt(tool.bytes),
    tags,
    off: tool.off === true,
    change: tool.change === 'added' || tool.change === 'changed' ? tool.change : null,
    held: tool.held === true,
  }
}

function projectConnectionState(
  conn: MarketConnection | undefined,
): WireMcpServerStatus['connectionState'] {
  if (!conn) return null
  if (
    conn.state === 'connected' ||
    conn.state === 'disconnected' ||
    conn.state === 'needs-reconnect' ||
    conn.state === 'error'
  ) {
    return conn.state
  }
  return null
}

function projectCheckState(check: McpCheck | undefined): {
  state: WireMcpServerStatus['checkState']
  reason: string | null
} {
  if (!check) return { state: null, reason: null }
  if (
    check.state === 'checking' ||
    check.state === 'connected' ||
    check.state === 'needs-sign-in' ||
    check.state === 'project-only'
  ) {
    return { state: check.state, reason: null }
  }
  if (check.state === 'error') {
    return { state: 'error', reason: safeTokenLabel(check.reason, 40) }
  }
  return { state: null, reason: null }
}

function projectMcpStatus(
  insight: McpServerInsight,
  connections: MarketConnections,
  checks: Record<string, McpCheck>,
  toolChanges: readonly McpToolChanges[],
  keys: MarketKeyState,
): WireMcpServerStatus | null {
  if (!insight || typeof insight.serverId !== 'string' || !SAFE_MCP_ID.test(insight.serverId)) {
    return null
  }
  const serverId = insight.serverId
  const rawState = insight.state?.state
  const runState: WireMcpServerStatus['runState'] =
    rawState === 'running' ||
    rawState === 'idle' ||
    rawState === 'starting' ||
    rawState === 'needs-sign-in' ||
    rawState === 'by-agent' ||
    rawState === 'error'
      ? rawState
      : 'idle'
  const instances = insight.state?.state === 'running' ? nonNegInt(insight.state.instances) : 0
  const tools = Array.isArray(insight.tools) ? insight.tools : null
  const changes = insight.changes ?? toolChanges.find((c) => c.serverId === serverId) ?? null
  const check = projectCheckState(Object.hasOwn(checks, serverId) ? checks[serverId] : undefined)
  const conn = Object.hasOwn(connections, serverId) ? connections[serverId] : undefined
  const keyNames = Object.hasOwn(keys, serverId) ? keys[serverId] : undefined
  const agents: WireMcpAgentCost[] = (Array.isArray(insight.agents) ? insight.agents : [])
    .filter((a) => isRealAgent(a.agentId))
    .map((a) => ({
      agentId: a.agentId,
      carry: a.carry === 'names' || a.carry === 'gateway' ? a.carry : 'full',
      tokens: nonNegInt(a.tokens),
    }))
  return {
    serverId,
    name: sanitizeText(insight.name, 80),
    title: sanitizeText(insight.title, MAX_TITLE_CHARS),
    runState,
    instances,
    toolsCount: tools ? tools.length : null,
    activeToolsCount: tools ? tools.filter((t) => !t.off && !t.held).length : null,
    connectionState: projectConnectionState(conn),
    checkState: check.state,
    checkReason: check.reason,
    pendingToolChanges: changedCount(changes),
    keysSetCount: Array.isArray(keyNames) ? keyNames.length : 0,
    agents,
  }
}

function toPublishableKind(kind: MarketKindFilter): PublishableKind | undefined {
  switch (kind) {
    case 'plugins':
      return 'agent-plugin'
    case 'skills':
      return 'skill'
    case 'mcp':
      return 'mcp-server'
    case 'workflows':
      return 'workflow'
    default:
      return undefined
  }
}

function settled<T>(result: PromiseSettledResult<T>): { value: T | null; ok: boolean } {
  return result.status === 'fulfilled'
    ? { value: result.value, ok: true }
    : { value: null, ok: false }
}

function emptyCatalog(): WireCatalogData {
  return { sections: [], fetchedAt: null, stale: false, hasError: false }
}

function emptyRemoteSkills(): WireRemoteSkillsData {
  return { catalog: [], repositories: [], own: [], stale: false, hasError: false }
}

function emptyCommunity(): WireCommunityData {
  return {
    signedIn: false,
    items: [],
    yours: [],
    hasMore: false,
    hasError: false,
    next: null,
    total: null,
    personalError: false,
    featured: [],
    featuredError: false,
  }
}

function emptyOwnPlugins(): WireOwnPluginsData {
  return { own: [], ownHasError: false }
}

export class MarketService {
  private readonly images = new MarketImages()
  private closing = false
  private readonly knownPlugins = new Set<string>()
  private readonly lastEmitAt = new Map<string, number>()

  // Cached remote/slow source snapshots kept independent from fast local overview.
  private catalogData: WireCatalogData = emptyCatalog()
  private remoteSkillsData: WireRemoteSkillsData = emptyRemoteSkills()
  private communityData: WireCommunityData = emptyCommunity()
  private ownPluginsData: WireOwnPluginsData = emptyOwnPlugins()

  private readonly sourceState: Record<RemoteSource, RemoteSourceState> = {
    catalog: 'idle',
    skills: 'idle',
    ownPlugins: 'idle',
    community: 'idle',
  }
  private readonly sourceGen: Record<RemoteSource, number> = {
    catalog: 0,
    skills: 0,
    ownPlugins: 0,
    community: 0,
  }
  private readonly sourceMode = new Map<RemoteSource, DiscoverMode>()
  private readonly pluginLifecycle: MarketPluginLifecycle<WireInstalledPlugin>
  private readonly mcpLifecycle: MarketMcpLifecycle<
    WireMcpServerStatus,
    WireMcpToolInfo,
    WireBuiltinMcp
  >
  private readonly mcpImport: MarketMcpImport
  private readonly modules: ReadonlyMap<string, Required<Service>>

  constructor(
    private readonly ctx: ServiceContext,
    mcpInstaller?: LiveMcpInstall,
    private readonly settings?: LiveSettings,
    native?: LiveNative,
    private readonly remoteAdmin?: RemoteMarketAdmin,
    hub?: RemoteHub,
    appearance?: SlotAppearanceStore,
  ) {
    this.modules = new Map<string, Required<Service>>([
      ['add', new MarketAdd(ctx, settings, mcpInstaller, remoteAdmin)],
      ['images', this.images],
      ['slots', new MarketSlots(ctx, settings ?? appearance)],
      ['computers', new MarketComputers(ctx, settings, hub, native, mcpInstaller)],
      ['contributions', new MarketContributions(ctx)],
      ['controls', new MarketControls(ctx, settings)],
      ['nativeext', new MarketNativeExtensions(ctx, settings, native)],
      ['publish', new MarketPublish(ctx, settings)],
      ['servers', new MarketServers(ctx, settings, mcpInstaller, remoteAdmin)],
      ['skills', new MarketSkills(ctx, settings, remoteAdmin)],
      ['views', new MarketViews(ctx, settings)],
    ])
    this.pluginLifecycle = new MarketPluginLifecycle(ctx, {
      sanitizeText,
      safeTokenLabel,
      projectInstalledPlugin: (plugin, locale) =>
        projectInstalledPlugin(plugin, locale, this.images),
      setKnownPlugins: (ids) => {
        this.knownPlugins.clear()
        for (const id of ids) this.knownPlugins.add(id)
      },
    })
    this.mcpLifecycle = new MarketMcpLifecycle(
      ctx,
      {
        isSafeMcpId: (id) => SAFE_MCP_ID.test(id),
        sanitizeMultilineText,
        nonNegInt,
        projectMcpStatus,
        projectMcpTool,
        projectBuiltinMcp: (status) => this.projectBuiltinWithLocalSettings(status),
        emitOAuth: (serverId, connectionState, oauth) => {
          if (!this.closing) {
            this.ctx.emit(0, { event: 'mcpOAuth', serverId, connectionState, oauth })
          }
        },
      },
      { settings, remoteAdmin },
    )
    this.mcpImport = new MarketMcpImport(ctx, mcpInstaller, { remoteAdmin })
  }

  private remoteStates(): WireRemoteStates {
    return {
      catalog: this.sourceState.catalog,
      skills: this.sourceState.skills,
      ownPlugins: this.sourceState.ownPlugins,
      community:
        (this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())
          ? this.sourceState.community
          : 'disabled',
    }
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    const { action } = data
    if (typeof action !== 'string') throw new PreviewError('invalid_request')

    if (action === 'overview') {
      for (const key of Object.keys(data)) {
        if (!OVERVIEW_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return { action: 'overview', refresh: data.refresh === true }
    }

    if (action === 'discover') {
      for (const key of Object.keys(data)) {
        if (!DISCOVER_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      let source: DiscoverSourceTarget = 'all'
      if (data.source !== undefined) {
        if (
          typeof data.source !== 'string' ||
          !DISCOVER_SOURCES.has(data.source as DiscoverSourceTarget)
        ) {
          throw new PreviewError('invalid_request')
        }
        source = data.source as DiscoverSourceTarget
      }
      let mode: DiscoverMode = 'cached'
      if (data.mode !== undefined) {
        if (data.mode !== 'cached' && data.mode !== 'refresh') {
          throw new PreviewError('invalid_request')
        }
        mode = data.mode
      }
      return { action: 'discover', source, mode }
    }

    if (action === 'search') {
      for (const key of Object.keys(data)) {
        if (!SEARCH_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.query !== 'string') throw new PreviewError('invalid_request')
      const query = data.query.trim()
      if (!query || query.length > MAX_QUERY_CHARS || hasForbiddenChars(query)) {
        throw new PreviewError('invalid_request')
      }
      let kind: MarketKindFilter = 'all'
      if (data.kind !== undefined) {
        if (typeof data.kind !== 'string' || !MARKET_KINDS.has(data.kind as MarketKindFilter)) {
          throw new PreviewError('invalid_request')
        }
        kind = data.kind as MarketKindFilter
      }
      return { action: 'search', query, kind }
    }

    if (action === 'communityPage') return { action, scope: directoryScope(data) }
    if (action === 'translateListing') {
      if (
        Object.keys(data).length !== 2 ||
        typeof data.text !== 'string' ||
        !data.text.trim() ||
        data.text.length > MAX_ABOUT_CHARS
      )
        throw new PreviewError('invalid_request')
      return { action, text: data.text, language: this.ctx.locale() }
    }
    if (action === 'detail') {
      for (const key of Object.keys(data)) {
        if (!DETAIL_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.kind !== 'string' || !DETAIL_KINDS.has(data.kind as MarketDetailKind)) {
        throw new PreviewError('invalid_request')
      }
      const kind = data.kind as MarketDetailKind
      if (
        typeof data.id !== 'string' ||
        !data.id ||
        data.id.length > MAX_ID_CHARS ||
        hasForbiddenChars(data.id)
      ) {
        throw new PreviewError('invalid_request')
      }
      const id = data.id
      if (kind === 'builtin-kettu' && id !== 'kettu') throw new PreviewError('invalid_request')
      if (kind === 'community' && !LISTING_ID.test(id)) throw new PreviewError('invalid_request')
      if (kind === 'plugin' && !PLUGIN_ID.test(id)) throw new PreviewError('invalid_request')
      if (kind === 'builtin-skill' && !SKILL_NAME.test(id)) {
        throw new PreviewError('invalid_request')
      }
      if (kind === 'mcp' && !SAFE_MCP_ID.test(id)) throw new PreviewError('invalid_request')
      if (kind === 'skill' && (id.includes('..') || id.includes('\\') || /\s/.test(id))) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'detail', kind, id }
    }

    if (action === 'getPluginChannels') {
      if (Object.keys(data).some((key) => key !== 'action'))
        throw new PreviewError('unexpected_field')
      return { action }
    }
    if (action === 'setPluginChannel' || action === 'setPluginChannelKinds') {
      const allowed = action === 'setPluginChannel' ? CHANNEL_KEYS : CHANNEL_KINDS_KEYS
      if (Object.keys(data).some((key) => !allowed.has(key)))
        throw new PreviewError('unexpected_field')
      if (
        typeof data.pluginId !== 'string' ||
        !PLUGIN_ID.test(data.pluginId) ||
        typeof data.channel !== 'string' ||
        !PLUGIN_CHANNEL_ID.test(data.channel)
      )
        throw new PreviewError('invalid_request')
      if (action === 'setPluginChannelKinds') {
        if (!Array.isArray(data.kinds) || !data.kinds.every(isPluginNoticeKind))
          throw new PreviewError('invalid_request')
        return {
          action,
          pluginId: data.pluginId,
          channel: data.channel,
          kinds: normalizePluginNoticeKinds(data.kinds),
        }
      }
      if (!isPluginNoticeKind(data.kind) || typeof data.enabled !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action,
        pluginId: data.pluginId,
        channel: data.channel,
        kind: data.kind,
        enabled: data.enabled,
      }
    }

    if (action === 'setPluginEnabled') {
      for (const key of Object.keys(data)) {
        if (!SET_PLUGIN_ENABLED_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (
        typeof data.pluginId !== 'string' ||
        !PLUGIN_ID.test(data.pluginId) ||
        typeof data.enabled !== 'boolean'
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'setPluginEnabled', pluginId: data.pluginId, enabled: data.enabled }
    }

    if (action === 'discoverPlugins') {
      for (const key of Object.keys(data)) {
        if (!DISCOVER_PLUGINS_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (data.sourceKind === 'github') {
        if (
          data.path !== undefined ||
          typeof data.url !== 'string' ||
          !data.url.trim() ||
          data.url.length > 2_048 ||
          hasForbiddenChars(data.url)
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'discoverPlugins', sourceKind: 'github', url: data.url.trim() }
      }
      if (data.sourceKind === 'local') {
        if (data.url !== undefined || !isSafeLocalPluginPath(data.path)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'discoverPlugins', sourceKind: 'local', path: data.path.trim() }
      }
      throw new PreviewError('invalid_request')
    }

    if (action === 'inspectPlugin') {
      for (const key of Object.keys(data)) {
        if (!INSPECT_PLUGIN_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      let meta: PluginInspectMeta | undefined
      if (data.meta !== undefined) {
        if (!isRecord(data.meta)) throw new PreviewError('invalid_request')
        for (const key of Object.keys(data.meta)) {
          if (!INSPECT_META_KEYS.has(key)) throw new PreviewError('unexpected_field')
        }
        if (
          (data.meta.publisher !== undefined &&
            data.meta.publisher !== null &&
            typeof data.meta.publisher !== 'string') ||
          (data.meta.official !== undefined && typeof data.meta.official !== 'boolean') ||
          (data.meta.title !== undefined &&
            data.meta.title !== null &&
            typeof data.meta.title !== 'string')
        ) {
          throw new PreviewError('invalid_request')
        }
        meta = {
          ...(data.meta.publisher !== undefined
            ? { publisher: data.meta.publisher as string | null }
            : {}),
          ...(data.meta.official !== undefined ? { official: data.meta.official as boolean } : {}),
          ...(data.meta.title !== undefined ? { title: data.meta.title as string | null } : {}),
        }
      }
      if (data.source !== undefined) {
        if (data.listingId !== undefined || !isRecord(data.source)) {
          throw new PreviewError('invalid_request')
        }
        const kind = data.source.kind
        if (kind === 'kettu') {
          for (const key of Object.keys(data.source)) {
            if (!INSPECT_SOURCE_KETTU_KEYS.has(key)) throw new PreviewError('unexpected_field')
          }
          if (typeof data.source.id !== 'string' || !LISTING_ID.test(data.source.id)) {
            throw new PreviewError('invalid_request')
          }
          return { action: 'inspectPlugin', target: { kind: 'kettu', id: data.source.id }, meta }
        }
        if (kind === 'github') {
          for (const key of Object.keys(data.source)) {
            if (!INSPECT_SOURCE_GITHUB_KEYS.has(key)) throw new PreviewError('unexpected_field')
          }
          const normalized = normalizeGithubPluginUrl(data.source.url)
          if (!normalized) throw new PreviewError('invalid_request')
          return { action: 'inspectPlugin', target: { kind: 'github', url: normalized }, meta }
        }
        if (kind === 'local') {
          for (const key of Object.keys(data.source)) {
            if (!INSPECT_SOURCE_LOCAL_KEYS.has(key)) throw new PreviewError('unexpected_field')
          }
          if (!isSafeLocalPluginPath(data.source.path)) {
            throw new PreviewError('invalid_request')
          }
          return {
            action: 'inspectPlugin',
            target: { kind: 'local', path: data.source.path.trim() },
            meta,
          }
        }
        if (kind === 'candidate') {
          for (const key of Object.keys(data.source)) {
            if (!INSPECT_SOURCE_CANDIDATE_KEYS.has(key)) throw new PreviewError('unexpected_field')
          }
          if (!isCandidateHandle(data.source.handle)) {
            throw new PreviewError('invalid_request')
          }
          return {
            action: 'inspectPlugin',
            target: { kind: 'candidate', handle: data.source.handle },
            meta,
          }
        }
        throw new PreviewError('invalid_request')
      }
      if (typeof data.listingId !== 'string' || !LISTING_ID.test(data.listingId)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'inspectPlugin', target: { kind: 'kettu', id: data.listingId }, meta }
    }

    if (action === 'installPlugin') {
      for (const key of Object.keys(data)) {
        if (!INSTALL_PLUGIN_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (data.confirm !== true || !isPlanHandle(data.handle)) {
        throw new PreviewError('invalid_request')
      }
      let listingId: string | null | undefined
      if (data.listingId !== undefined) {
        if (data.listingId === null || data.listingId === '') {
          listingId = null
        } else if (typeof data.listingId === 'string' && LISTING_ID.test(data.listingId)) {
          listingId = data.listingId
        } else {
          throw new PreviewError('invalid_request')
        }
      }
      let version: string | null | undefined
      if (data.version !== undefined) {
        if (data.version === null || data.version === '') {
          version = null
        } else if (isSafeOptionalVersion(data.version)) {
          version = data.version
        } else {
          throw new PreviewError('invalid_request')
        }
      }
      let acceptRecall: string | null | undefined
      if (data.acceptRecall !== undefined) {
        if (data.acceptRecall === null) {
          acceptRecall = null
        } else if (isSafeRecallId(data.acceptRecall)) {
          acceptRecall = data.acceptRecall
        } else {
          throw new PreviewError('invalid_request')
        }
      }
      if (data.includeRequired !== undefined && typeof data.includeRequired !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'installPlugin',
        handle: data.handle,
        ...(listingId !== undefined ? { listingId } : {}),
        ...(version !== undefined ? { version } : {}),
        ...(acceptRecall !== undefined ? { acceptRecall } : {}),
        ...(data.includeRequired !== undefined ? { includeRequired: data.includeRequired } : {}),
      }
    }

    if (action === 'discardPluginPlan') {
      for (const key of Object.keys(data)) {
        if (!DISCARD_PLAN_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (data.handle !== undefined && !isPlanHandle(data.handle)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'discardPluginPlan', handle: data.handle }
    }

    if (action === 'uninstallPlugin') {
      for (const key of Object.keys(data)) {
        if (!UNINSTALL_PLUGIN_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (
        data.confirm !== true ||
        typeof data.pluginId !== 'string' ||
        !PLUGIN_ID.test(data.pluginId) ||
        (data.version !== undefined && !isSafeOptionalVersion(data.version)) ||
        (data.undoable !== undefined && typeof data.undoable !== 'boolean')
      ) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'uninstallPlugin',
        pluginId: data.pluginId,
        ...(data.version !== undefined ? { version: data.version } : {}),
        ...(data.undoable !== undefined ? { undoable: data.undoable } : {}),
      }
    }

    if (action === 'restorePlugin') {
      for (const key of Object.keys(data)) {
        if (!RESTORE_PLUGIN_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.pluginId !== 'string' || !PLUGIN_ID.test(data.pluginId)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'restorePlugin', pluginId: data.pluginId }
    }

    if (action === 'checkMcpServer') {
      for (const key of Object.keys(data)) {
        if (!CHECK_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.serverId !== 'string' || !SAFE_MCP_ID.test(data.serverId)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'checkMcpServer', serverId: data.serverId }
    }

    if (action === 'reconnectSessionMcp') {
      for (const key of Object.keys(data)) {
        if (!RECONNECT_SESSION_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.serverId !== 'string' || !SAFE_MCP_ID.test(data.serverId)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'reconnectSessionMcp', serverId: data.serverId }
    }

    if (action === 'acceptMcpTools') {
      for (const key of Object.keys(data)) {
        if (!ACCEPT_MCP_TOOLS_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (
        data.confirm !== true ||
        typeof data.serverId !== 'string' ||
        !SAFE_MCP_ID.test(data.serverId) ||
        !isDiffReviewHandle(data.handle) ||
        !Array.isArray(data.names) ||
        data.names.length === 0 ||
        !data.names.every((name) => strictToolName(name) !== null)
      ) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'acceptMcpTools',
        serverId: data.serverId,
        handle: data.handle,
        names: data.names as string[],
      }
    }

    if (
      action === 'mcpDiscoveryNotice' ||
      action === 'externalMcpStatus' ||
      action === 'rotateExternalToken' ||
      action === 'builtinAgents'
    ) {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      return { action }
    }
    if (action === 'updateCliAgents') {
      const patch = { ...data }
      delete patch.action
      return { action, patch: parseCliAgentsPatch(patch) }
    }
    if (action === 'updateExternalMcp') {
      const patch = { ...data }
      delete patch.action
      return { action, patch: parseExternalMcpPatch(patch) }
    }
    if (action === 'dismissMcpNotice') {
      if (!isSafeMcpNoticeId(data.id)) throw new PreviewError('invalid_request')
      if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
      return { action, id: data.id }
    }
    if (action === 'retryBuiltinMcp') {
      for (const key of Object.keys(data)) {
        if (!RETRY_BUILTIN_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      return { action: 'retryBuiltinMcp' }
    }

    if (action === 'connectMcpOAuth') {
      for (const key of Object.keys(data)) {
        if (!CONNECT_MCP_OAUTH_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.serverId !== 'string' || !SAFE_MCP_ID.test(data.serverId)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'connectMcpOAuth', serverId: data.serverId }
    }

    if (action === 'reopenMcpOAuth') {
      for (const key of Object.keys(data)) {
        if (!REOPEN_MCP_OAUTH_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.serverId !== 'string' || !SAFE_MCP_ID.test(data.serverId)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'reopenMcpOAuth', serverId: data.serverId }
    }

    if (action === 'cancelMcpOAuth') {
      for (const key of Object.keys(data)) {
        if (!CANCEL_MCP_OAUTH_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (typeof data.serverId !== 'string' || !SAFE_MCP_ID.test(data.serverId)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'cancelMcpOAuth', serverId: data.serverId }
    }

    if (action === 'disconnectMcpOAuth') {
      for (const key of Object.keys(data)) {
        if (!DISCONNECT_MCP_OAUTH_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (
        data.confirm !== true ||
        typeof data.serverId !== 'string' ||
        !SAFE_MCP_ID.test(data.serverId)
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'disconnectMcpOAuth', serverId: data.serverId }
    }

    if (action === 'previewMcp') {
      for (const key of Object.keys(data)) {
        if (!PREVIEW_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      return { action: 'previewMcp', text: validateMcpPasteText(data.text) }
    }

    if (action === 'discoverMcp') {
      for (const key of Object.keys(data)) {
        if (!DISCOVER_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      return { action: 'discoverMcp' }
    }

    if (action === 'addMcp') {
      for (const key of Object.keys(data)) {
        if (!ADD_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (data.confirmed !== true || !isMcpImportHandle(data.handle)) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'addMcp', handle: data.handle }
    }

    if (action === 'manageMcp') {
      for (const key of Object.keys(data)) {
        if (!MANAGE_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (
        data.confirmed !== true ||
        !isMcpImportHandle(data.handle) ||
        !isMcpManageOperation(data.operation)
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'manageMcp', handle: data.handle, operation: data.operation }
    }

    if (action === 'manualMcp') {
      for (const key of Object.keys(data)) {
        if (!MANUAL_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      return { action: 'manualMcp' }
    }

    if (action === 'discardMcp') {
      for (const key of Object.keys(data)) {
        if (!DISCARD_MCP_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      return { action: 'discardMcp' }
    }

    throw new PreviewError('unsupported_op')
  }

  /**
   * Fast local-only snapshot (the 8 local host RPCs). Never waits for network fetches
   * or external CLI scans so first paint and local management stay instant.
   */
  private async loadLocalOverview(): Promise<WireMarketOverview> {
    const locale = this.ctx.locale()
    const cloudEnabled = this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()

    const [
      builtinSkillsRes,
      pluginsRes,
      mcpStatusRes,
      mcpInsightRes,
      connectionsRes,
      checksRes,
      toolChangesRes,
      keysRes,
    ] = await Promise.allSettled([
      this.ctx.port.request('market.builtinSkills', undefined),
      this.ctx.port.request('plugins.list', undefined),
      this.ctx.port.request('mcp.status', undefined),
      this.ctx.port.request('market.mcpInsight', {}),
      this.ctx.port.request('market.connections', undefined),
      this.ctx.port.request('market.mcpChecks', undefined),
      this.ctx.port.request('market.mcpToolChanges', undefined),
      this.ctx.port.request('market.keys', undefined),
    ])

    const builtinSkillsS = settled(builtinSkillsRes)
    const pluginsS = settled(pluginsRes)
    const mcpStatusS = settled(mcpStatusRes)
    const mcpInsightS = settled(mcpInsightRes)
    const connectionsS = settled(connectionsRes)
    const checksS = settled(checksRes)
    const toolChangesS = settled(toolChangesRes)
    const keysS = settled(keysRes)

    const anyLocalOk = builtinSkillsS.ok || pluginsS.ok || mcpStatusS.ok || mcpInsightS.ok
    if (!anyLocalOk) {
      throw new PreviewError('request_failed')
    }

    const builtinSkills = (
      Array.isArray(builtinSkillsS.value?.skills) ? builtinSkillsS.value.skills : []
    )
      .map(projectBuiltinSkill)
      .filter((item): item is WireBuiltinSkill => item !== null)

    const installedPlugins = (Array.isArray(pluginsS.value?.plugins) ? pluginsS.value.plugins : [])
      .map((p) => projectInstalledPlugin(p, locale, this.images))
      .filter((item): item is WireInstalledPlugin => item !== null)

    this.knownPlugins.clear()
    for (const plugin of installedPlugins) {
      this.knownPlugins.add(plugin.id)
    }

    const connections = isRecord(connectionsS.value) ? connectionsS.value : {}
    const checks = isRecord(checksS.value) ? checksS.value : {}
    const toolChanges = Array.isArray(toolChangesS.value) ? toolChangesS.value : []
    const keys = isRecord(keysS.value) ? keysS.value : {}

    const mcpServers = (Array.isArray(mcpInsightS.value) ? mcpInsightS.value : [])
      .map((item) => projectMcpStatus(item, connections, checks, toolChanges, keys))
      .filter((item): item is WireMcpServerStatus => item !== null)
    this.mcpLifecycle.setKnownServers(mcpServers.map((s) => s.serverId))

    if (!cloudEnabled) this.resetCommunity('disabled')

    return {
      action: 'overview',
      generatedAt: Date.now(),
      cloudEnabled,
      signedIn: cloudEnabled && this.communityData.signedIn,
      remote: this.remoteStates(),
      catalog: this.catalogData,
      skills: {
        catalog: this.remoteSkillsData.catalog,
        repositories: this.remoteSkillsData.repositories,
        builtin: builtinSkills,
        own: this.remoteSkillsData.own,
        stale: this.remoteSkillsData.stale,
        hasError: this.remoteSkillsData.hasError,
      },
      community: {
        ...this.communityData,
        hasError: cloudEnabled && this.communityData.hasError,
      },
      plugins: {
        installed: installedPlugins,
        own: this.ownPluginsData.own,
        hasError: !pluginsS.ok,
        ownHasError: this.ownPluginsData.ownHasError,
      },
      mcp: {
        builtin: projectBuiltinMcp(mcpStatusS.value, await this.readKettuSettingsSlice()),
        servers: mcpServers,
        hasError: !mcpStatusS.ok,
        insightHasError: !mcpInsightS.ok,
      },
    }
  }

  private projectBuiltinWithLocalSettings(status: McpStatus | null): WireBuiltinMcp | null {
    return projectBuiltinMcp(status, this.settings?.snapshot().mcp?.kettu ?? null)
  }

  private async readKettuSettingsSlice(): Promise<BuiltinKettuSettingsSlice | null> {
    if (this.settings) return this.settings.snapshot().mcp?.kettu ?? null
    if (this.remoteAdmin) {
      try {
        const part = await this.remoteAdmin.getSettings()
        return part?.mcp?.kettu ?? null
      } catch {
        return null
      }
    }
    return null
  }

  private async loadBuiltinAgents(): Promise<{
    action: 'builtinAgents'
    agents: WireBuiltinMcpAgent[]
    offAgents: string[]
  }> {
    const [listRes, kettu] = await Promise.all([
      this.ctx.port.request('agents.list', undefined).catch(() => []),
      this.readKettuSettingsSlice(),
    ])
    const agents = (Array.isArray(listRes) ? listRes : [])
      .map(projectBuiltinAgent)
      .filter((item): item is WireBuiltinMcpAgent => item !== null)
    const offAgents = Array.isArray(kettu?.off)
      ? kettu.off.filter((id): id is string => isRealAgent(id))
      : []
    return { action: 'builtinAgents', agents, offAgents }
  }

  /**
   * Starts detached, deduplicated remote/slow fetches per source and returns immediately
   * so LiveServices's serialized market queue stays free for local actions, search and close.
   */
  private startDiscover(source: DiscoverSourceTarget, mode: DiscoverMode): WireDiscoverAck {
    const targets: RemoteSource[] =
      source === 'all' ? ['catalog', 'skills', 'ownPlugins', 'community'] : [source]
    let started = false
    for (const target of targets) {
      if (this.launchRemoteSource(target, mode)) {
        started = true
      }
    }
    return {
      action: 'discover',
      started,
      remote: this.remoteStates(),
    }
  }

  private resetCommunity(state: 'idle' | 'disabled'): void {
    this.sourceGen.community++
    this.sourceMode.delete('community')
    this.sourceState.community = state
    this.communityData = emptyCommunity()
    this.pluginLifecycle.clearVerifiedListings()
  }

  private launchRemoteSource(source: RemoteSource, mode: DiscoverMode): boolean {
    if (this.closing) return false
    if (source === 'community' && !(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) {
      this.resetCommunity('disabled')
      return false
    }
    const current = this.sourceState[source]
    const activeMode = this.sourceMode.get(source)
    // Deduplicate: cached mode skips if already loading or ready; refresh skips only if a refresh is already running.
    if (mode === 'cached' && (current === 'loading' || current === 'ready')) {
      return false
    }
    if (mode === 'refresh' && current === 'loading' && activeMode === 'refresh') {
      return false
    }

    const gen = ++this.sourceGen[source]
    this.sourceState[source] = 'loading'
    this.sourceMode.set(source, mode)
    const locale = this.ctx.locale()

    const finish = (state: 'ready' | 'error', payload: Record<string, unknown>): void => {
      if (this.closing || this.sourceGen[source] !== gen) return
      this.sourceState[source] = state
      this.sourceMode.delete(source)
      this.ctx.emit(0, {
        event: 'discover',
        source,
        state,
        remote: this.remoteStates(),
        ...payload,
      })
    }

    if (source === 'catalog') {
      const params = mode === 'refresh' ? { refresh: true } : { cached: true }
      void this.ctx.port.request('market.catalog', params).then(
        (res) => {
          const sections = (Array.isArray(res?.sections) ? res.sections : [])

            .map(projectCatalogSection)
            .filter((sec): sec is WireCatalogSection => sec !== null)
          const hasError = Boolean(res?.error)
          const hasItems = sections.some((s) => s.items.length > 0)
          this.catalogData = {
            sections,
            fetchedAt: optTimestamp(res?.fetchedAt),
            stale: res?.stale === true,
            hasError,
          }
          finish(hasError && !hasItems ? 'error' : 'ready', { catalog: this.catalogData })
        },
        () => {
          this.catalogData = { ...this.catalogData, hasError: true }
          finish('error', { catalog: this.catalogData })
        },
      )
      return true
    }

    if (source === 'skills') {
      const params = mode === 'refresh' ? { refresh: true } : { cached: true }
      void this.ctx.port.request('market.skills', params).then(
        (res) => {
          const catalog = (Array.isArray(res?.catalog) ? res.catalog : [])
            .map(projectCatalogSkill)
            .filter((item): item is WireCatalogSkill => item !== null)
          const repositories = (Array.isArray(res?.repositories) ? res.repositories : [])

            .map(projectSkillRepo)
            .filter((repo): repo is WireSkillRepository => repo !== null)
          const own = (Array.isArray(res?.own) ? res.own : [])
            .map(projectAgentOwnSkill)
            .filter((item): item is WireAgentOwnSkill => item !== null)
          const hasError = Boolean(res?.error)
          this.remoteSkillsData = {
            catalog,
            repositories,
            own,
            stale: res?.stale === true,
            hasError,
          }
          finish(hasError && catalog.length === 0 && own.length === 0 ? 'error' : 'ready', {
            skills: this.remoteSkillsData,
          })
        },
        () => {
          this.remoteSkillsData = { ...this.remoteSkillsData, hasError: true }
          finish('error', { skills: this.remoteSkillsData })
        },
      )
      return true
    }

    if (source === 'ownPlugins') {
      const params = mode === 'refresh' ? { refresh: true } : {}
      void this.ctx.port.request('market.ownPlugins', params).then(
        (res) => {
          const own = (Array.isArray(res?.plugins) ? res.plugins : [])
            .map(projectOwnPlugin)
            .filter((item): item is WireAgentOwnPlugin => item !== null)
          const ownHasError = (res?.errors?.length ?? 0) > 0
          this.ownPluginsData = { own, ownHasError }
          finish(ownHasError && own.length === 0 ? 'error' : 'ready', {
            ownPlugins: this.ownPluginsData,
          })
        },
        () => {
          this.ownPluginsData = { ...this.ownPluginsData, ownHasError: true }
          finish('error', { ownPlugins: this.ownPluginsData })
        },
      )
      return true
    }

    // community
    const params = mode === 'refresh' ? { refresh: true } : {}
    const isCurrentPage = () => !this.closing && this.sourceGen.community === gen
    const emit = () =>
      finish(
        this.communityData.hasError && this.communityData.items.length === 0 ? 'error' : 'ready',
        { community: this.communityData },
      )
    let pageSettled = false
    void this.ctx.port
      .request('market.community', params)
      .then((res) => {
        if (!isCurrentPage()) return
        this.communityData = {
          ...this.communityData,
          ...projectCommunityPage(res, locale, this.images),
        }
      })
      .catch(() => {
        if (isCurrentPage()) this.communityData = { ...this.communityData, hasError: true }
      })
      .then(() => {
        if (isCurrentPage()) {
          pageSettled = true
          emit()
        }
      })
    void this.ctx.port
      .request('market.communityFeatured', params)
      .then((items) => {
        if (!isCurrentPage()) return
        if (!Array.isArray(items)) throw new PreviewError('request_failed')
        const featured = items
          .map((item) => projectCommunityItem(item, locale, this.images))
          .filter((item) => item !== null)
        this.communityData = { ...this.communityData, featured, featuredError: false }
      })
      .catch(() => {
        if (isCurrentPage()) this.communityData = { ...this.communityData, featuredError: true }
      })
      .then(() => {
        if (!isCurrentPage()) return
        if (pageSettled) {
          emit()
        } else if (this.communityData.featured.length > 0 && !this.communityData.featuredError) {
          // Keep the directory in flight so a cached discover still deduplicates.
          this.ctx.emit(0, {
            event: 'discover',
            source,
            state: 'loading',
            remote: this.remoteStates(),
            community: this.communityData,
          })
        }
      })
    return true
  }

  private async runSearch(query: string, kind: MarketKindFilter): Promise<WireMarketSearch> {
    const locale = this.ctx.locale()
    const cloudEnabled = this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()
    const publishKind = toPublishableKind(kind)
    const searchMcp = kind === 'all' || kind === 'mcp'

    const [mcpRes, communityRes] = await Promise.allSettled([
      searchMcp
        ? this.ctx.port.request('market.search', { query })
        : Promise.resolve({ query, items: [], error: null }),
      cloudEnabled
        ? this.ctx.port.request('market.community', {
            q: query,
            ...(publishKind ? { kind: publishKind } : {}),
          })
        : Promise.resolve({
            signedIn: false,
            items: [],
            next: null,
            yours: [],
            error: null,
          }),
    ])

    const mcpS = settled(mcpRes)
    const communityS = settled(communityRes)

    if (searchMcp && !mcpS.ok && (!cloudEnabled || !communityS.ok)) {
      throw new PreviewError('request_failed')
    }

    const mcp = (Array.isArray(mcpS.value?.items) ? mcpS.value.items : [])
      .map(projectCatalogServer)
      .filter((item): item is WireCatalogServer => item !== null)

    const community = (Array.isArray(communityS.value?.items) ? communityS.value.items : [])
      .map((item) => projectCommunityItem(item, locale, this.images))
      .filter((item): item is WireCommunityItem => item !== null)

    return {
      action: 'search',
      query,
      kind,
      mcp,
      community,
      next: communityS.value?.next ?? null,
      total:
        communityS.value &&
        community.length === communityS.value.items.length &&
        'total' in communityS.value
          ? (communityS.value.total ?? null)
          : null,
      mcpHasError: searchMcp && (!mcpS.ok || Boolean(mcpS.value?.error)),
      communityHasError: cloudEnabled && (!communityS.ok || Boolean(communityS.value?.error)),
    }
  }

  private async loadDetail(
    rowId: number,
    kind: MarketDetailKind,
    id: string,
  ): Promise<WireMarketDetail> {
    const locale = this.ctx.locale()

    if (kind === 'builtin-kettu') {
      const [status, kettu] = await Promise.all([
        this.ctx.port.request('mcp.status', undefined),
        this.readKettuSettingsSlice(),
      ])
      const builtin = projectBuiltinMcp(status, kettu)
      if (!builtin) {
        return { action: 'detail', kind, id, missing: true, detail: null }
      }
      return {
        action: 'detail',
        kind,
        id,
        missing: false,
        detail: { kind: 'builtin-kettu', builtin },
      }
    }

    if (kind === 'plugin') {
      const res = await this.ctx.port.request('plugins.list', undefined)
      const list = Array.isArray(res?.plugins) ? res.plugins : []
      const raw = list.find((p) => p.id === id)
      if (!raw) {
        return { action: 'detail', kind, id, missing: true, detail: null }
      }
      const plugin = projectInstalledPlugin(raw, locale, this.images)
      if (!plugin) {
        return { action: 'detail', kind, id, missing: true, detail: null }
      }
      this.knownPlugins.add(plugin.id)
      const c = raw.contents
      const pickNames = (items: readonly { name: string; title?: string }[] | undefined) =>
        (Array.isArray(items) ? items : [])

          .map((item) => sanitizeText(item.title || item.name, 80))
          .filter((name) => name.length > 0)
      const settings = (Array.isArray(c.settings) ? c.settings : [])

        .map((setting) => projectPluginSetting(setting, raw, locale))
        .filter((s): s is WirePluginSettingSummary => s !== null)

      return {
        action: 'detail',
        kind,
        id,
        missing: false,
        detail: {
          kind: 'plugin',
          plugin,
          skillNames: pickNames(c.skills),
          serverNames: pickNames(c.servers),
          commandNames: pickNames(c.commands),
          roleNames: pickNames(c.roles),
          workflowNames: pickNames(c.workflows),
          themeNames: pickNames(c.themes),
          templateNames: pickNames(c.templates),
          toolNames: pickNames(c.tools),
          settings,
          warningsCount: Array.isArray(c.warnings) ? c.warnings.length : 0,
        },
      }
    }

    if (kind === 'mcp') {
      const detail = await this.mcpLifecycle.loadMcpDetail(rowId, id)
      if (!detail) {
        return { action: 'detail', kind, id, missing: true, detail: null }
      }
      return {
        action: 'detail',
        kind,
        id,
        missing: false,
        detail,
      }
    }

    if (kind === 'builtin-skill' || kind === 'skill') {
      // Never pass kind:'local' or arbitrary filesystem paths to market.skillFiles.
      const rpcKind = kind === 'builtin-skill' ? 'builtin' : 'installed'
      const res = await this.ctx.port.request('market.skillFiles', {
        id,
        kind: rpcKind,
      })
      const name = safeTokenLabel(res?.name, 80) ?? id
      const files = (Array.isArray(res?.files) ? res.files : [])
        .map((file) => {
          const safeName = safeRelativeFileName(file.path)
          return safeName ? { name: safeName, size: nonNegInt(file.size) } : null
        })
        .filter((f): f is { name: string; size: number } => f !== null)
      return {
        action: 'detail',
        kind,
        id,
        missing: false,
        detail: {
          kind,
          name,
          title: sanitizeText(displayTitle(name), MAX_TITLE_CHARS) || name,
          description: sanitizeText(res?.description, MAX_DESC_CHARS),
          markdownPreview: sanitizeMultilineText(res?.skillMd, MAX_SKILL_MD_CHARS),
          files,
          truncated: res?.truncated === true,
        },
      }
    }

    // Community listing detail.
    if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) {
      throw new PreviewError('operation_restricted')
    }
    const listing = await this.ctx.port.request('market.communityListing', { id })
    if (
      listing?.state === 'listed' &&
      listing.listing.kind !== 'plugin' &&
      !isDesktopMarketKind(listing.listing.kind)
    ) {
      this.pluginLifecycle.recordCommunityListing(null, id)
      this.images.forget(id)
      throw new PreviewError('operation_restricted')
    }
    const media = this.images.recordCommunityListing(id, listing)
    if (!listing || listing.state === 'gone' || listing.state === 'taken-down') {
      this.pluginLifecycle.recordCommunityListing(null, id)
      const state = listing?.state === 'taken-down' ? 'taken-down' : 'gone'
      return {
        action: 'detail',
        kind,
        id,
        missing: state === 'gone',
        detail: {
          kind: 'community',
          state,
          item: null,
          about: null,
          adds: [],
          hasServer: false,
          hasBundle: false,
          canPreviewInstall: false,
        },
      }
    }
    const raw = listing.listing
    const canPreviewInstall = this.pluginLifecycle.recordCommunityListing(raw, id)
    const item = projectCommunityItem(
      {
        id: raw.id,
        handle: raw.handle,
        slug: raw.slug,
        name: raw.name,
        kind: raw.kind,
        harness: raw.harness,
        description: raw.description,
        category: raw.category,
        tags: raw.tags,
        locales: raw.locales,
        runtimeTier: raw.runtimeTier,
        visibility: raw.visibility,
        official: raw.official,
        version: raw.version,
        installs: raw.installs,
        updatedAt: raw.updatedAt,
        adds: raw.adds,
      },
      locale,
    )
    if (item) {
      const installed = await this.installedListing(item)
      if (installed) item.installedId = installed
    }
    const adds = (Array.isArray(raw.adds) ? raw.adds : [])

      .map((group) => {
        const label = safeTokenLabel(group.label, 32)
        if (!label) return null
        const items = (Array.isArray(group.items) ? group.items : [])

          .map((entry) => sanitizeText(entry, 80))
          .filter((entry) => entry.length > 0)
        return { label, items }
      })
      .filter((g): g is { label: string; items: string[] } => g !== null)

    return {
      action: 'detail',
      kind,
      id,
      missing: item === null,
      detail: {
        kind: 'community',
        state: 'listed',
        item,
        about: sanitizeMultilineText(communityAbout(raw, locale) ?? '', MAX_ABOUT_CHARS) || null,
        screenshotCount: media?.screenshotCount ?? 0,
        adds,
        hasServer: Boolean(listing.server),
        hasBundle: Boolean(listing.bundle),
        canPreviewInstall,
      },
    }
  }

  private async installedListing(item: WireCommunityItem): Promise<string | undefined> {
    switch (item.kind) {
      case 'skill':
      case 'mcp-server': {
        const marketplace =
          this.settings?.snapshot().marketplace ??
          (await this.remoteAdmin?.getSettings())?.marketplace
        const kept = item.kind === 'skill' ? marketplace?.skills : marketplace?.mcp
        return kept?.find((entry) => entry.source === 'kettu' && entry.id === kettuId(item.id))?.id
      }
      case 'workflow': {
        const workflows = await this.ctx.port.request('workflows.list', undefined)
        return workflows.find(
          (entry) => entry.origin?.kind === 'community' && entry.origin.listingId === item.id,
        )?.id
      }
      default:
        return undefined
    }
  }

  // Opening Notifications reads only the installed channels. It must never start marketplace
  // discovery, inspect MCP credentials, or return plugin settings and per-channel configuration.
  private async getPluginChannels() {
    const { plugins } = await this.ctx.port.request('plugins.list', undefined)
    if (!Array.isArray(plugins)) throw new PreviewError('request_failed')
    const locale = this.ctx.locale()
    const sources = []
    for (const plugin of plugins) {
      if (!plugin?.contents?.channels?.length || !PLUGIN_ID.test(plugin.id)) continue
      const channels = projectChannels(plugin, locale)
      if (!channels.length) continue
      const c = plugin.contents
      const title = sanitizeText(
        pluginText(c.titles ?? {}, c.title || c.name, locale),
        MAX_TITLE_CHARS,
      )
      sources.push({
        id: plugin.id,
        title: title || plugin.id,
        state: pluginState(plugin),
        channels,
      })
    }
    return { action: 'getPluginChannels', sources }
  }

  private async setPluginChannel(
    change: Extract<ParsedRequest, { action: 'setPluginChannel' | 'setPluginChannelKinds' }>,
  ) {
    const { pluginId, channel } = change
    const { plugins } = await this.ctx.port.request('plugins.list', undefined)
    const plugin = plugins.find((p) => p.id === pluginId)
    if (!plugin || !plugin.contents.channels?.some((c) => c.id === channel)) {
      throw new PreviewError('not_found')
    }
    const previous = plugin.channelKinds?.[channel] ?? []
    if (!Array.isArray(previous) || !previous.every(isPluginNoticeKind))
      throw new PreviewError('request_failed')
    const kinds =
      change.action === 'setPluginChannelKinds'
        ? change.kinds
        : togglePluginNoticeKind(previous, change.kind, change.enabled)
    const saved = await this.ctx.port.request('plugins.setChannelKinds', {
      pluginId,
      channel,
      kinds,
    })
    const projected = projectInstalledPlugin(saved, this.ctx.locale(), this.images)
    const current = projected?.channels.find((entry) => entry.id === channel)
    if (
      !projected ||
      projected.id !== pluginId ||
      !current ||
      !samePluginNoticeKinds(current.kinds, kinds)
    ) {
      throw new PreviewError('request_failed')
    }
    return { action: change.action, plugin: projected }
  }

  private async setPluginEnabled(
    pluginId: string,
    enabled: boolean,
  ): Promise<WirePluginToggleResult> {
    if (!this.knownPlugins.has(pluginId)) {
      const listRes = await this.ctx.port.request('plugins.list', undefined)
      const list = Array.isArray(listRes?.plugins) ? listRes.plugins : []
      for (const p of list) {
        if (PLUGIN_ID.test(p.id)) this.knownPlugins.add(p.id)
      }
      if (!this.knownPlugins.has(pluginId)) {
        throw new PreviewError('not_found')
      }
    }
    const updated = await this.ctx.port.request('plugins.setEnabled', {
      pluginId,
      enabled,
    })
    const projected = projectInstalledPlugin(updated, this.ctx.locale(), this.images)
    if (!projected) throw new PreviewError('request_failed')
    return {
      action: 'setPluginEnabled',
      plugin: projected,
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (isRecord(data) && typeof data.action === 'string') {
      if (data.action === 'editBuiltin') return this.mcpLifecycle.editBuiltin(data)
      const separator = data.action.indexOf('.')
      if (separator > 0) {
        const namespace = data.action.slice(0, separator)
        const service = this.modules.get(namespace === 'avatars' ? 'add' : namespace)
        if (service) return service.handle(id, token, data)
      }
    }
    const req = this.parseRequest(data)
    try {
      switch (req.action) {
        case 'overview':
          return await this.loadLocalOverview()
        case 'discover':
          return this.startDiscover(req.source, req.mode)
        case 'communityPage': {
          if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()))
            throw new PreviewError('operation_restricted')
          const result = await this.ctx.port.request('market.community', req.scope)
          return {
            action: req.action,
            ...projectCommunityPage(result, this.ctx.locale(), this.images),
          }
        }
        case 'translateListing': {
          const translated = await this.ctx.port.request('market.translateListing', {
            text: req.text,
            language: req.language,
          })
          if (!translated.translation?.trim()) throw new PreviewError('request_failed')
          return {
            action: req.action,
            translation: sanitizeMultilineText(translated.translation, MAX_ABOUT_CHARS),
          }
        }
        case 'search':
          return await this.runSearch(req.query, req.kind)
        case 'detail':
          return await this.loadDetail(id, req.kind, req.id)
        case 'getPluginChannels':
          return await this.getPluginChannels()
        case 'setPluginChannel':
        case 'setPluginChannelKinds':
          return await this.setPluginChannel(req)
        case 'setPluginEnabled':
          return await this.setPluginEnabled(req.pluginId, req.enabled)
        case 'discoverPlugins':
          return req.sourceKind === 'github'
            ? await this.pluginLifecycle.discoverGithubPlugins(req.url)
            : await this.pluginLifecycle.discoverLocalPlugins(req.path)
        case 'inspectPlugin':
          return await this.pluginLifecycle.inspectPlugin(
            req.target,
            req.meta ? { meta: req.meta } : undefined,
          )
        case 'installPlugin':
          return await this.pluginLifecycle.installPlugin(req.handle, {
            ...(req.listingId !== undefined ? { listingId: req.listingId } : {}),
            ...(req.version !== undefined ? { version: req.version } : {}),
            ...(req.acceptRecall !== undefined ? { acceptRecall: req.acceptRecall } : {}),
            ...(req.includeRequired !== undefined ? { includeRequired: req.includeRequired } : {}),
          })
        case 'discardPluginPlan':
          return {
            action: 'discardPluginPlan',
            discarded: await this.pluginLifecycle.discardHandle(req.handle),
          }
        case 'uninstallPlugin':
          return await this.pluginLifecycle.uninstallPlugin(req.pluginId, {
            ...(req.version !== undefined ? { version: req.version } : {}),
            ...(req.undoable === true ? { undoable: true } : {}),
          })
        case 'restorePlugin':
          return await this.pluginLifecycle.restorePlugin(req.pluginId)
        case 'checkMcpServer':
          return await this.mcpLifecycle.checkMcpServer(req.serverId)
        case 'reconnectSessionMcp':
          return await this.mcpLifecycle.reconnectSessionMcp(id, req.serverId)
        case 'acceptMcpTools':
          return await this.mcpLifecycle.acceptMcpTools(id, req.serverId, req.handle, req.names)
        case 'mcpDiscoveryNotice':
          return await this.mcpLifecycle.loadMcpDiscoveryNotice()
        case 'updateCliAgents':
          return await this.mcpLifecycle.updateCliAgents(req.patch)
        case 'updateExternalMcp':
          return await this.mcpLifecycle.updateExternalMcp(req.patch)
        case 'dismissMcpNotice':
          return await this.mcpLifecycle.dismissMcpNotice(req.id)
        case 'externalMcpStatus':
          return await this.mcpLifecycle.loadExternalMcpStatus()
        case 'builtinAgents':
          return await this.loadBuiltinAgents()
        case 'rotateExternalToken':
          return await this.mcpLifecycle.rotateExternalToken()
        case 'retryBuiltinMcp':
          return await this.mcpLifecycle.retryBuiltinMcp()
        case 'connectMcpOAuth':
          return await this.mcpLifecycle.connectMcpOAuth(req.serverId)
        case 'reopenMcpOAuth':
          return await this.mcpLifecycle.reopenMcpOAuth(req.serverId)
        case 'cancelMcpOAuth':
          return await this.mcpLifecycle.cancelMcpOAuth(req.serverId)
        case 'disconnectMcpOAuth':
          return await this.mcpLifecycle.disconnectMcpOAuth(req.serverId)
        case 'previewMcp':
          return await this.mcpImport.previewMcp(id, req.text)
        case 'discoverMcp':
          return await this.mcpImport.discoverMcp(id)
        case 'addMcp':
          return await this.mcpImport.addMcp(id, req.handle)
        case 'manageMcp':
          return await this.mcpImport.manageMcp(id, req.handle, req.operation)
        case 'manualMcp':
          return await this.mcpImport.manualMcp(id)
        case 'discardMcp':
          return await this.mcpImport.discardMcp(id)
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private emitChanged(scope: 'plugins' | 'mcp' | 'skills' | 'community'): void {
    const now = Date.now()
    const prev = this.lastEmitAt.get(scope) ?? 0
    if (now - prev < EVENT_COALESCE_MS) return
    this.lastEmitAt.set(scope, now)
    this.ctx.emit(0, { event: 'changed', scope })
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    for (const service of this.modules.values()) service.receive(event)
    switch (event.type) {
      case 'plugins.changed':
        this.emitChanged('plugins')
        break
      case 'market.mcpToolsChanged':
        this.mcpLifecycle.invalidateServerReviews(event.serverId)
        this.emitChanged('mcp')
        break
      case 'market.connectionChanged':
        this.mcpLifecycle.onConnectionChanged(event)
        this.emitChanged('mcp')
        break
      case 'market.mcpCheckChanged':
      case 'market.discoveryChanged':
      case 'market.keysChanged':
        this.emitChanged('mcp')
        break
      case 'market.skillTerminalChanged':
        this.emitChanged('skills')
        break
      case 'market.publishedChanged':
        // A different account can own the next page. Discard pending results as well as cached rows.
        this.resetCommunity('idle')
        this.ctx.emit(0, { event: 'changed', scope: 'community' })
        break
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.sourceGen.catalog++
    this.sourceGen.skills++
    this.sourceGen.ownPlugins++
    this.sourceGen.community++
    this.sourceMode.clear()
    this.knownPlugins.clear()
    this.lastEmitAt.clear()
    this.mcpLifecycle.close()
    await Promise.all([
      this.mcpImport.close(),
      this.pluginLifecycle.close(),
      ...Array.from(this.modules.values(), (service) => service.close()),
    ])
  }
}
