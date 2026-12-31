// Live Marketplace MCP servers service (`servers.*` actions) for GPUI `--live` mode.
// Handles official MCP registry and Kettu community listing details, installation and updates
// via LiveMcpInstall, installed server management (enable/disable, agents, tools, run settings,
// project scoping, endpoint editing, encrypted keys/secrets, OAuth connect/disconnect, uninstall),
// runtime diagnostics (instances + stop, reconnect, recent calls, masked stderr logs), and
// terminal/external-app MCP takeover with upstream confirmation plans.
import { createHash, randomBytes } from 'node:crypto'
import { basename } from 'node:path'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import {
  communityAbout,
  communityDescription,
  communityName,
  kettuId,
  listingIdOf,
  type BundleInput,
  type BundlePlan,
  type BundleRef,
  type BundleType,
  type CommunityListing,
} from '@shared/market-community'
import { HANDLE, LISTING_ID } from '@shared/market-publish'
import {
  MCP_RUN_DEFAULTS,
  MCP_RUN_LIMITS,
  MCP_RUN_MODES,
  runOf,
  serverName,
  specInputs,
  specRuns,
  type CatalogServer,
  type ConnectStart,
  type MarketConnection,
  type MarketConnections,
  type MarketKeysPatch,
  type MarketKeyState,
  type MarketServer,
  type McpOAuth,
  type McpRun,
  type McpRunMode,
  type McpSpec,
  type McpValue,
} from '@shared/marketplace'
import { applyListEdit, type ListEdit, type SettingsPatch } from '@shared/settings'
import type { HostSettingsPart } from '@shared/remote/host-admin'
import { formatServiceInputLabel } from '@shared/marketplace-item'
import { formatMcpCommand, splitCommand } from '@shared/mcp-command'
import type { McpCheck } from '@shared/mcp-discovery'
import {
  changedCount,
  type McpCallRecord,
  type McpInstanceInfo,
  type McpProjects,
  type McpRunState,
  type McpServerInsight,
  type McpServerLog,
  type McpToolChanges,
  type McpToolGuard,
  type McpToolInfo,
  type SessionMcpServer,
} from '@shared/mcp-insight'
import {
  isTerminalTarget,
  MCP_TERMINAL_APPS,
  redactMcpPreviewUrl,
  terminalApp,
  type McpTerminalBackup,
  type McpTerminalChoice,
  type McpTerminalDrift,
  type McpTerminalOffPlan,
  type McpTerminalPlan,
  type McpTerminalRow,
  type McpTerminalTarget,
} from '@shared/mcp-terminal'
import { toolDiffDigest } from '../../../src/agent-host/mcp-router/tool-diff-digest'
import {
  mergeSettings,
  SettingsError,
  validateSettingsPatch,
} from '../../../src/host-services/settings-schema'
import { sanitizeDeviceVerificationLocation } from './live-market-calls'
import { projectToolDiffs, strictToolName, type WireMcpToolDiff } from './live-market-mcp'
import type { LiveMcpInstall } from './live-mcp-install'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const SAFE_MCP_ID = /^[A-Za-z0-9._:/@-]{1,160}$/
const LOCAL_BUNDLE_ID_RE = /^local-mcpb:[a-z0-9][a-z0-9._-]{0,63}$/
const BUNDLE_HANDLE_RE = /^srvbun_[0-9a-f]{32}$/
const DIFF_HANDLE_RE = /^srvdiff_[0-9a-f]{32}$/
const INSTANCE_HANDLE_RE = /^srvinst_[0-9a-f]{32}$/
const PROJECT_HANDLE_RE = /^srvproj_[0-9a-f]{32}$/
const TERMINAL_PLAN_HANDLE_RE = /^srvterm_[0-9a-f]{32}$/
const DEVICE_USER_CODE_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,31}$/
const HEADER_NAME_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]{1,128}$/
const BACKUP_ID_RE = /^[A-Za-z0-9._:-]{1,160}$/
const NO_MCP_EDITS_RE = /Unknown setting "marketplace\.(mcpEdit|skillsEdit)"/
const ABSOLUTE_PATH_RE = /^(?:\/|(?:[A-Za-z]:[\\/])|(?:\\\\[^\\]+[\\/][^\\]+))/

const REVIEW_TTL_MS = 10 * 60_000
const PLAN_TTL_MS = 10 * 60_000
const BUNDLE_TTL_MS = 15 * 60_000
const BROWSER_OAUTH_TTL_MS = 10 * 60_000
const OPEN_OAUTH_TTL_MS = 30_000
const MAX_DEVICE_OAUTH_TTL_MS = 30 * 60_000
const RECENT_CALL_WINDOW_MS = 30 * 86_400_000

const MAX_TITLE_CHARS = 160
const MAX_DESC_CHARS = 1200
const MAX_ABOUT_CHARS = 4000
const MAX_CALLS = 120
const MAX_LOG_CHARS = 32_768
const MAX_TERMINAL_DIFF_CHARS = 16_384
const MAX_COMMAND_LINE_CHARS = 2048
const MAX_URL_CHARS = 2048
const MAX_LOCAL_BUNDLE_PATH_CHARS = 1024
const MAX_BUNDLE_VALUE_CHARS = 16_384
const MAX_BUNDLE_MULTI_LINES = 64
const MAX_HEADERS = 32
const MAX_HEADER_VALUE_CHARS = 1024
const MAX_KEY_VALUE_CHARS = 8192
const MAX_QUERY_CHARS = 120
const MAX_LOGIN_ID_CHARS = 128
const MAX_STAGED = 64

/**
 * Remote host-admin adapter matching `src/shared/remote/host-admin.ts` (`settings.get`,
 * `settings.update`, and `marketplace.setKeys`) so paired remote hosts support the full
 * upstream MCP server lifecycle without touching local desktop settings or key stores.
 */
export interface RemoteMarketAdmin {
  getSettings(): Promise<
    Pick<HostSettingsPart, 'marketplace'> & Partial<Pick<HostSettingsPart, 'cloud' | 'mcp'>>
  >
  updateSettings(
    patch: SettingsPatch,
  ): Promise<
    Pick<HostSettingsPart, 'marketplace'> & Partial<Pick<HostSettingsPart, 'cloud' | 'mcp'>>
  >
  setKeys(patch: MarketKeysPatch): Promise<MarketKeyState>
}

const CALL_RANGES: Record<'hour' | 'day' | 'week' | 'month', number> = {
  hour: 3_600_000,
  day: 86_400_000,
  week: 7 * 86_400_000,
  month: 30 * 86_400_000,
}

export type WireServerRunState =
  'running' | 'idle' | 'starting' | 'needs-sign-in' | 'by-agent' | 'error'

export type WireServerOAuthErrorCode =
  | 'oauth_failed'
  | 'oauth_expired'
  | 'oauth_denied'
  | 'browser_unavailable'
  | 'oauth_invalid_response'

export interface WireServerOAuthState {
  phase: 'starting' | 'waiting' | 'failed' | 'expired'
  kind: 'browser' | 'device' | 'open' | null
  openedOnHost: boolean
  userCode: string | null
  verificationLocation: string | null
  expiresAt: number | null
  errorCode: WireServerOAuthErrorCode | null
}

export interface WireServerInput {
  name: string
  label: string
  secret: boolean
  required: boolean
  description: string
  prefix: string | null
  isSet: boolean
}

export interface WireStaticHeader {
  name: string
  value: string
}

export interface WireServerSpecSummary {
  type: 'http' | 'stdio'
  transport: 'http' | 'sse' | 'stdio' | 'node-stdio'
  runsPreview: string
  commandLine: string | null
  url: string | null
  staticHeaders: WireStaticHeader[]
  hasOAuth: boolean
  oauthFlow: 'browser' | 'device' | null
  inputs: WireServerInput[]
}

export interface WireServerRunSettings {
  mode: McpRunMode
  idleMinutes: number
  startSeconds: number
}

export interface WireServerProjects {
  mode: 'all' | 'only' | 'except'
  selectedHandles: string[]
}

export interface WireInstalledServer {
  id: string
  name: string
  title: string
  source: 'registry' | 'manual' | 'kettu' | 'plugin'
  version: string | null
  on: boolean
  agents: 'all' | string[]
  run: WireServerRunSettings
  toolsOff: string[]
  projects: WireServerProjects
  terminal: boolean
  fromPlugin: boolean
  canEditEndpoint: boolean
  canUninstall: boolean
  keysSet: string[]
  updateVersion: string | null
}

export interface WireServerStatus {
  runState: WireServerRunState
  instances: number
  toolsCount: number | null
  activeToolsCount: number | null
  connectionState: 'connected' | 'disconnected' | 'needs-reconnect' | 'error' | null
  connectionAccount: string | null
  checkState: 'checking' | 'connected' | 'needs-sign-in' | 'project-only' | 'error' | null
  checkReason: string | null
  pendingToolChanges: number
  lastUsedAt: number | null
  lastUsedAgentId: string | null
}

export interface WireServerTool {
  name: string
  summary: string
  bytes: number
  tags: ('read-only' | 'changes' | 'deletes')[]
  off: boolean
  change: 'added' | 'changed' | null
  held: boolean
}

export type WireServerToolDiff = WireMcpToolDiff

export interface WireServerToolChanges {
  guard: McpToolGuard | null
  added: string[]
  changed: string[]
  removed: string[]
  diffs: WireServerToolDiff[]
  truncated: boolean
  diffReviewHandle: string | null
}

export interface WireServerInstance {
  handle: string
  sharing: 'session' | 'folder' | 'all' | 'link'
  running: boolean
  forCurrentSession: boolean
  folderLabel: string
  startedAt: number | null
  lastCallAt: number | null
  stopsAt: number | null
}

export interface WireServerSessionState {
  runState: WireServerRunState
  instances: number
  tools: number | null
  tokens: number | null
  off: boolean
  routed: boolean
  project: boolean
}

export interface WireAvailableAgent {
  id: string
  name: string
  carry: 'full' | 'names' | 'gateway' | null
  tokens: number | null
}

export interface WireAvailableProject {
  handle: string
  name: string
}

export interface WireTerminalSummary {
  activeCount: number
  totalCount: number
  activeTargets: { target: string; label: string }[]
}

export interface WireServerDetail {
  action: 'servers.detail'
  kind: 'installed' | 'catalog' | 'missing'
  serverId: string
  listingId: string | null
  title: string
  publisher: string
  official: boolean
  description: string
  version: string | null
  updated: string | null
  brand: string | null
  websiteHost: string | null
  repositoryHost: string | null
  spec: WireServerSpecSummary | null
  installed: WireInstalledServer | null
  status: WireServerStatus | null
  tools: WireServerTool[] | null
  toolChanges: WireServerToolChanges | null
  instances: WireServerInstance[]
  sessionState: WireServerSessionState | null
  oauth: WireServerOAuthState | null
  availableAgents: WireAvailableAgent[]
  availableProjects: WireAvailableProject[]
  terminalSummary: WireTerminalSummary
  hasBundle: boolean
  bundle: WireCommunityBundleSummary | null
  canMutate: boolean
}

export interface WireCommunityBundleSummary {
  from: 'upload' | 'url'
  size: number | null
  host: string | null
}

export interface WireBundleInput {
  key: string
  title: string
  description: string
  type: BundleInput['type']
  secret: boolean
  required: boolean
  multiple: boolean
  defaultValue: string | null
  previousValue: string | null
  min: number | null
  max: number | null
  env: string | null
  args: boolean
  keptInStore: boolean
}

export interface WireBundlePlan {
  handle: string | null
  source: 'community' | 'local'
  listingId: string | null
  update: boolean
  name: string
  version: string
  type: BundleType
  runs: string
  blocked: string | null
  inputs: WireBundleInput[]
  availableAgents: { id: string; name: string }[]
  canMutate: boolean
}

export type WireBundlePrepareResult =
  | {
      action: 'servers.bundlePrepare'
      autoCommitted: true
      detail: WireServerDetail
    }
  | {
      action: 'servers.bundlePrepare'
      autoCommitted: false
      plan: WireBundlePlan
    }

export interface WireCommunityServerDetail {
  action: 'servers.community'
  listingId: string
  state: 'listed' | 'taken-down' | 'gone'
  handle: string | null
  slug: string | null
  name: string
  description: string
  about: string | null
  kind: string | null
  official: boolean
  version: string | null
  installs: number | null
  updatedAt: string | null
  hasServer: boolean
  hasBundle: boolean
  bundle: WireCommunityBundleSummary | null
  canMutate: boolean
  availableAgents: { id: string; name: string }[]
  serverDetail: WireServerDetail | null
}

export interface WireServerCall {
  at: number
  tool: string
  agentId: string | null
  inSession: boolean
  app: string | null
  folderLabel: string | null
  ms: number
  bytes: number
  result: 'ok' | 'tool-error' | 'error' | 'refused' | 'cancelled'
  error: string | null
}

export interface WireServerLog {
  instanceHandle: string | null
  folderLabel: string
  running: boolean
  text: string
  truncated: boolean
}

export interface WireTerminalRow {
  target: McpTerminalTarget
  label: string
  isApp: boolean
  fileLabel: string
  on: boolean
  unsupported: 'format' | 'no-bridge' | null
  own: number
  backedUpAt: number | null
  changed: number
  error: string | null
  sharedLabels: string[]
}

export interface WireTerminalFileChange {
  fileLabel: string
  keys: string[]
  kind: 'servers' | 'tools'
  tools: number
  before: string
  after: string
  truncated: boolean
}

export interface WireTerminalPlan {
  action: 'servers.terminalPlan'
  target: McpTerminalTarget
  planHandle: string
  files: WireTerminalFileChange[]
  imports: { name: string; command: string; keys: boolean }[]
  entries: { name: string; replaces: boolean }[]
}

export interface WireTerminalOffPlan {
  action: 'servers.terminalOffPlan'
  target: McpTerminalTarget
  back: { name: string; command: string; keys: boolean }[]
  removed: string[]
  tools: number
}

export interface WireTerminalDrift {
  name: string
  kind: 'changed' | 'removed'
  command: string | null
  keys: boolean
}

export interface WireTerminalBackup {
  id: string
  at: number
  reason: 'takeover' | 'update' | 'apply' | 'restore' | 'off'
  servers: number
  first: boolean
}

interface ActiveServerOAuth {
  loginId: string
  serverId: string
  fresh: boolean
  phase: 'starting' | 'waiting'
  kind: 'browser' | 'device' | 'open'
  openedOnHost: boolean
  userCode: string | null
  verificationLocation: string | null
  expiresAt: number
  errorCode: WireServerOAuthErrorCode | null
  timer: ReturnType<typeof setTimeout> | null
}

interface StagedDiffReview {
  handle: string
  serverId: string
  digest: string
  pendingNames: Set<string>
  createdAt: number
}

interface StagedTerminalPlan {
  handle: string
  target: McpTerminalTarget
  planId: string
  createdAt: number
}

interface StagedBundlePlan {
  handle: string
  token: string
  source: 'community' | 'local'
  listingId: string | null
  update: boolean
  plan: BundlePlan
  keptEnvKeys: Set<string>
  createdAt: number
  timer: ReturnType<typeof setTimeout> | null
}

interface StagedInstance {
  serverId: string
  instanceId: string
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasForbiddenChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function settled<T>(result: PromiseSettledResult<T>): { value: T | null; ok: boolean } {
  return result.status === 'fulfilled'
    ? { value: result.value, ok: true }
    : { value: null, ok: false }
}

function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  let clean = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > maxLen) clean = clean.slice(0, maxLen - 1).trimEnd() + '…'
  return clean
}

function sanitizeMultiline(value: unknown, maxLen: number): { text: string; truncated: boolean } {
  if (typeof value !== 'string') return { text: '', truncated: false }
  const normalized = value.replace(/\r\n?/g, '\n')
  const clean = normalized.replace(/[\p{Cc}\ud800-\udfff]/gu, (ch) =>
    ch === '\n' || ch === '\t' ? ch : '',
  )
  if (clean.length > maxLen) {
    return { text: `${clean.slice(0, maxLen - 1)}…`, truncated: true }
  }
  return { text: clean, truncated: false }
}

function safeHostOf(url: unknown): string | null {
  if (typeof url !== 'string' || !url.trim()) return null
  const parsed = URL.parse(url.trim())
  if (!parsed || (parsed.protocol !== 'https:' && parsed.protocol !== 'http:')) return null
  return parsed.hostname.replace(/^www\./i, '') || null
}

function safeDateString(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > 40 || !/^[0-9T:.Z+-]+$/.test(trimmed)) return null
  return trimmed
}

function safeTimestamp(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) return null
  return Math.floor(value)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? Math.floor(value) : 0
}

function safeFolderLabel(folder: unknown): string {
  if (typeof folder !== 'string' || !folder.trim()) return ''
  const trimmed = folder.trim().replace(/[\\/]+$/, '')
  if (!trimmed) return ''
  const name = basename(trimmed)
  return sanitizeText(name || trimmed, 80)
}

function safeLoginId(value: unknown): string | null {
  if (typeof value !== 'string' || value.length === 0 || value.length > MAX_LOGIN_ID_CHARS) {
    return null
  }
  if (/[\p{Cc}\ud800-\udfff\s]/u.test(value)) return null
  return value
}

function projectRawConnectionState(
  conn: MarketConnection | undefined,
): 'connected' | 'disconnected' | 'needs-reconnect' | 'error' | null {
  if (!conn || typeof conn !== 'object') return null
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

function classifyOAuthError(
  rawError?: string,
  connection?: MarketConnection,
): WireServerOAuthErrorCode {
  const hint =
    typeof rawError === 'string' && rawError
      ? rawError
      : connection?.state === 'error'
        ? connection.message
        : connection?.state === 'needs-reconnect'
          ? connection.reason
          : ''
  if (/expir|timed?\s*out/i.test(hint)) return 'oauth_expired'
  if (/denied|cancel|declin|reject/i.test(hint)) return 'oauth_denied'
  return 'oauth_failed'
}

function projectRunState(raw: McpRunState | undefined): {
  runState: WireServerRunState
  instances: number
} {
  const s = raw?.state
  const runState: WireServerRunState =
    s === 'running' ||
    s === 'idle' ||
    s === 'starting' ||
    s === 'needs-sign-in' ||
    s === 'by-agent' ||
    s === 'error'
      ? s
      : 'idle'
  const instances =
    raw?.state === 'running' && typeof raw.instances === 'number' && Number.isFinite(raw.instances)
      ? Math.max(0, Math.floor(raw.instances))
      : 0
  return { runState, instances }
}

function projectTransport(spec: McpSpec): WireServerSpecSummary['transport'] {
  if (spec.type === 'http') return spec.transport === 'sse' ? 'sse' : 'http'
  return spec.runtime === 'node' ? 'node-stdio' : 'stdio'
}

function validateServerId(value: unknown): string {
  if (typeof value !== 'string' || !SAFE_MCP_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function validateListingId(value: unknown): string {
  if (typeof value !== 'string' || !LISTING_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function validateAgentsChoice(raw: unknown): 'all' | AgentId[] {
  if (raw === undefined || raw === 'all') return 'all'
  if (!Array.isArray(raw) || raw.length > 64) throw new PreviewError('invalid_request')
  const out: AgentId[] = []
  const seen = new Set<string>()
  for (const entry of raw) {
    if (typeof entry !== 'string' || !isAgentId(entry) || harnessOf(entry) === 'fake-agent') {
      throw new PreviewError('invalid_request')
    }
    if (!seen.has(entry)) {
      seen.add(entry)
      out.push(entry)
    }
  }
  return out
}

function validateInputValues(raw: unknown, allowNull: boolean): Record<string, string | null> {
  if (raw === undefined) return {}
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  const entries = Object.entries(raw)
  if (entries.length > 64) throw new PreviewError('invalid_request')
  const out: Record<string, string | null> = {}
  for (const [key, value] of entries) {
    if (key.length === 0 || key.length > 128 || hasForbiddenChars(key)) {
      throw new PreviewError('invalid_request')
    }
    if (value === null) {
      if (!allowNull) throw new PreviewError('invalid_request')
      out[key] = null
      continue
    }
    if (typeof value !== 'string' || value.length > MAX_KEY_VALUE_CHARS || /[\0\r\n]/.test(value)) {
      throw new PreviewError('invalid_request')
    }
    out[key] = value
  }
  return out
}

function terminalTargetLabel(target: McpTerminalTarget, agentNames: Map<string, string>): string {
  const app = terminalApp(target)
  if (app) return MCP_TERMINAL_APPS[app]
  return agentNames.get(target) ?? target
}

function isNewerVersion(
  latest: string | null | undefined,
  current: string | null | undefined,
): boolean {
  if (!latest || !latest.trim()) return false
  if (!current || !current.trim()) return true
  return latest.trim() !== current.trim()
}

function summarizeBundleRef(
  bundle: BundleRef | null | undefined,
): WireCommunityBundleSummary | null {
  if (!bundle) return null
  if (bundle.from === 'upload') {
    return {
      from: 'upload',
      size: nonNegInt(bundle.size),
      host: null,
    }
  }
  return {
    from: 'url',
    size: null,
    host: safeHostOf(bundle.url),
  }
}

function deterministicManualIdForLocalBundle(localBundleId: string): string {
  const hex = createHash('sha256').update(`kettu-local-mcpb:${localBundleId}`).digest('hex')
  return `manual:${hex.slice(0, 8)}-${hex.slice(8, 12)}-4${hex.slice(13, 16)}-a${hex.slice(17, 20)}-${hex.slice(20, 32)}`
}

function validateLocalBundlePath(raw: unknown): string {
  if (typeof raw !== 'string') throw new PreviewError('invalid_request')
  const trimmed = raw.trim()
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_LOCAL_BUNDLE_PATH_CHARS ||
    hasForbiddenChars(trimmed) ||
    !ABSOLUTE_PATH_RE.test(trimmed) ||
    !/\.mcpb$/i.test(trimmed)
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function validateBundleValues(
  plan: BundlePlan,
  raw: unknown,
  keptEnvKeys: ReadonlySet<string>,
): { args: Record<string, string>; env: Record<string, string> } {
  const values: Record<string, string> = {}
  if (raw !== undefined) {
    if (!isRecord(raw)) throw new PreviewError('invalid_request')
    const declared = new Map(plan.inputs.map((input) => [input.key, input]))
    const entries = Object.entries(raw)
    if (entries.length > 64) throw new PreviewError('invalid_request')
    for (const [key, val] of entries) {
      const input = declared.get(key)
      if (!input || typeof val !== 'string') throw new PreviewError('invalid_request')
      if (input.multiple && !input.secret) {
        const lines = val
          .replace(/\r/g, '')
          .split('\n')
          .map((line) => line.trim())
          .filter(Boolean)
        if (lines.length > MAX_BUNDLE_MULTI_LINES) throw new PreviewError('invalid_request')
        for (const line of lines) {
          if (line.length > MAX_BUNDLE_VALUE_CHARS || hasForbiddenChars(line)) {
            throw new PreviewError('invalid_request')
          }
        }
        values[key] = lines.join('\n')
      } else {
        if (val.length > MAX_BUNDLE_VALUE_CHARS || /[\0\r\n]/.test(val) || hasForbiddenChars(val)) {
          throw new PreviewError('invalid_request')
        }
        values[key] = val.trim()
      }
    }
  }

  const args: Record<string, string> = {}
  const env: Record<string, string> = {}
  for (const input of plan.inputs) {
    let value = values[input.key] ?? ''
    if (input.type === 'boolean' && value === '') {
      value = input.default === 'true' ? 'true' : 'false'
    }
    const kept = Boolean(input.env && keptEnvKeys.has(input.env))
    if (input.required && value === '' && !kept && !input.default) {
      throw new PreviewError('invalid_request')
    }
    if (value !== '') {
      if (input.type === 'boolean' && value !== 'true' && value !== 'false') {
        throw new PreviewError('invalid_request')
      }
      if (input.type === 'number') {
        const parts = input.multiple && !input.secret ? value.split('\n') : [value]
        for (const part of parts) {
          const n = Number(part)
          if (
            !Number.isFinite(n) ||
            (input.min !== undefined && n < input.min) ||
            (input.max !== undefined && n > input.max)
          ) {
            throw new PreviewError('invalid_request')
          }
        }
      }
    }
    if (input.env && value !== '') env[input.env] = value
    if (input.args) args[input.key] = value
  }
  return { args, env }
}

const DETAIL_KEYS = new Set(['action', 'serverId', 'refreshCatalog'])
const SEARCH_KEYS = new Set(['action', 'query'])
const COMMUNITY_KEYS = new Set(['action', 'listingId', 'refresh'])
const INSTALL_KEYS = new Set([
  'action',
  'serverId',
  'agents',
  'values',
  'connectOAuth',
  'detectSignIn',
])
const INSTALL_COMMUNITY_KEYS = new Set([
  'action',
  'listingId',
  'agents',
  'values',
  'connectOAuth',
  'detectSignIn',
  'update',
])
const DETECT_SIGN_IN_KEYS = new Set(['action', 'serverId', 'url', 'headers', 'autoConnect'])
const BUNDLE_PREPARE_KEYS = new Set([
  'action',
  'source',
  'listingId',
  'path',
  'update',
  'autoCommitIfReady',
])
const BUNDLE_COMMIT_KEYS = new Set(['action', 'handle', 'confirm', 'agents', 'values'])
const BUNDLE_CANCEL_KEYS = new Set(['action', 'handle'])
const CHECK_UPDATE_KEYS = new Set(['action', 'serverId'])
const SET_ON_KEYS = new Set(['action', 'serverId', 'on'])
const SET_AGENTS_KEYS = new Set(['action', 'serverId', 'agents'])
const SET_TOOL_OFF_KEYS = new Set(['action', 'serverId', 'toolName', 'off'])
const SET_RUN_KEYS = new Set(['action', 'serverId', 'mode', 'idleMinutes', 'startSeconds'])
const SET_PROJECTS_KEYS = new Set(['action', 'serverId', 'mode', 'projectHandles'])
const SET_ENDPOINT_KEYS = new Set([
  'action',
  'serverId',
  'commandLine',
  'url',
  'headers',
  'detectSignIn',
])
const SET_TERMINAL_KEYS = new Set(['action', 'serverId', 'terminal'])
const SET_KEYS_KEYS = new Set(['action', 'serverId', 'values'])
const UNINSTALL_KEYS = new Set(['action', 'serverId', 'confirm'])
const ACCEPT_TOOLS_KEYS = new Set(['action', 'serverId', 'handle', 'names', 'confirm'])
const SERVER_ID_ONLY_KEYS = new Set(['action', 'serverId'])
const STOP_KEYS = new Set(['action', 'serverId', 'instanceHandle'])
const OAUTH_DISCONNECT_KEYS = new Set(['action', 'serverId', 'confirm'])
const CALLS_KEYS = new Set(['action', 'serverId', 'failed', 'range', 'query', 'limit'])
const TERMINAL_LIST_KEYS = new Set(['action'])
const TERMINAL_TARGET_KEYS = new Set(['action', 'target'])
const TERMINAL_ON_KEYS = new Set(['action', 'target', 'planHandle', 'confirm'])
const TERMINAL_OFF_KEYS = new Set(['action', 'target', 'confirm'])
const TERMINAL_RESOLVE_KEYS = new Set(['action', 'target', 'choices', 'confirm'])
const TERMINAL_RESTORE_KEYS = new Set(['action', 'target', 'backupId', 'confirm'])

export class MarketServers {
  private readonly catalogCache = new Map<string, CatalogServer>()
  private readonly communityCache = new Map<string, CommunityListing>()
  private readonly detectedOAuth = new Map<string, McpOAuth>()
  private readonly stagedReviews = new Map<string, StagedDiffReview>()
  private readonly stagedBundles = new Map<string, StagedBundlePlan>()
  private readonly instanceHandles = new Map<string, StagedInstance>()
  private readonly projectHandles = new Map<string, string>()
  private readonly projectPathToHandle = new Map<string, string>()
  private readonly terminalPlans = new Map<string, StagedTerminalPlan>()
  private readonly activeOAuth = new Map<string, ActiveServerOAuth>()
  private readonly oauthOutcomes = new Map<string, WireServerOAuthState>()
  private readonly cancelledLogins = new Set<string>()
  private remoteKeptCache: MarketServer[] | null = null
  private closing = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings,
    private readonly installer?: LiveMcpInstall,
    private readonly remoteAdmin?: RemoteMarketAdmin,
  ) {}

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    const { action } = data
    if (!action.startsWith('servers.')) {
      throw new PreviewError('unsupported_op')
    }

    switch (action) {
      case 'servers.detail': {
        checkAllowedKeys(data, DETAIL_KEYS)
        const serverId = validateServerId(data.serverId)
        if (data.refreshCatalog !== undefined && typeof data.refreshCatalog !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return this.loadDetail(id, serverId, data.refreshCatalog === true)
      }
      case 'servers.search': {
        checkAllowedKeys(data, SEARCH_KEYS)
        if (
          typeof data.query !== 'string' ||
          data.query.trim().length === 0 ||
          data.query.length > MAX_QUERY_CHARS ||
          hasForbiddenChars(data.query)
        ) {
          throw new PreviewError('invalid_request')
        }
        return this.searchRegistry(data.query.trim())
      }
      case 'servers.community': {
        checkAllowedKeys(data, COMMUNITY_KEYS)
        const listingId = validateListingId(data.listingId)
        if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return this.loadCommunity(id, listingId, data.refresh === true)
      }
      case 'servers.install': {
        checkAllowedKeys(data, INSTALL_KEYS)
        const serverId = validateServerId(data.serverId)
        const agents = validateAgentsChoice(data.agents)
        const rawValues = validateInputValues(data.values, false)
        if (data.connectOAuth !== undefined && typeof data.connectOAuth !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.detectSignIn !== undefined && typeof data.detectSignIn !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return this.installCatalogServer(
          id,
          serverId,
          agents,
          rawValues as Record<string, string>,
          data.connectOAuth === true,
          data.detectSignIn,
        )
      }
      case 'servers.installCommunity': {
        checkAllowedKeys(data, INSTALL_COMMUNITY_KEYS)
        const listingId = validateListingId(data.listingId)
        const agents = validateAgentsChoice(data.agents)
        const rawValues = validateInputValues(data.values, false)
        if (data.connectOAuth !== undefined && typeof data.connectOAuth !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.detectSignIn !== undefined && typeof data.detectSignIn !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.update !== undefined && typeof data.update !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return this.installCommunityServer(
          id,
          listingId,
          agents,
          rawValues as Record<string, string>,
          data.connectOAuth === true,
          data.update === true,
          data.detectSignIn,
        )
      }
      case 'servers.detectSignIn': {
        checkAllowedKeys(data, DETECT_SIGN_IN_KEYS)
        if (data.autoConnect !== undefined && typeof data.autoConnect !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const autoConnect = data.autoConnect !== false
        if (data.serverId !== undefined) {
          if (data.url !== undefined || data.headers !== undefined) {
            throw new PreviewError('invalid_request')
          }
          return this.detectServerSignIn(id, validateServerId(data.serverId), autoConnect)
        }
        return this.detectUrlSignIn(data.url, data.headers)
      }
      case 'servers.bundlePrepare': {
        checkAllowedKeys(data, BUNDLE_PREPARE_KEYS)
        if (data.source !== 'community' && data.source !== 'local') {
          throw new PreviewError('invalid_request')
        }
        if (data.update !== undefined && typeof data.update !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.autoCommitIfReady !== undefined && typeof data.autoCommitIfReady !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.source === 'community') {
          if (data.path !== undefined) throw new PreviewError('invalid_request')
          const listingId = validateListingId(data.listingId)
          return this.prepareCommunityBundle(
            id,
            listingId,
            data.update === true,
            data.autoCommitIfReady === true,
          )
        }
        if (data.listingId !== undefined || data.update === true) {
          throw new PreviewError('invalid_request')
        }
        const filePath = validateLocalBundlePath(data.path)
        return this.prepareLocalBundle(filePath)
      }
      case 'servers.bundleCommit': {
        checkAllowedKeys(data, BUNDLE_COMMIT_KEYS)
        if (
          data.confirm !== true ||
          typeof data.handle !== 'string' ||
          !BUNDLE_HANDLE_RE.test(data.handle)
        ) {
          throw new PreviewError('invalid_request')
        }
        const agents = validateAgentsChoice(data.agents)
        return this.commitBundle(id, data.handle, agents, data.values)
      }
      case 'servers.bundleCancel': {
        checkAllowedKeys(data, BUNDLE_CANCEL_KEYS)
        if (typeof data.handle !== 'string' || !BUNDLE_HANDLE_RE.test(data.handle)) {
          throw new PreviewError('invalid_request')
        }
        await this.cancelBundleHandle(data.handle)
        return { action: 'servers.bundleCancel', cancelled: true }
      }
      case 'servers.checkUpdate': {
        checkAllowedKeys(data, CHECK_UPDATE_KEYS)
        return this.checkUpdate(validateServerId(data.serverId))
      }
      case 'servers.setOn': {
        checkAllowedKeys(data, SET_ON_KEYS)
        const serverId = validateServerId(data.serverId)
        if (typeof data.on !== 'boolean') throw new PreviewError('invalid_request')
        await this.mutateServer(serverId, (server) => ({ ...server, on: data.on as boolean }))
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.setAgents': {
        checkAllowedKeys(data, SET_AGENTS_KEYS)
        const serverId = validateServerId(data.serverId)
        const agents = validateAgentsChoice(data.agents)
        await this.mutateServer(serverId, (server) => ({ ...server, agents }))
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.setToolOff': {
        checkAllowedKeys(data, SET_TOOL_OFF_KEYS)
        const serverId = validateServerId(data.serverId)
        const toolName = strictToolName(data.toolName)
        if (!toolName || typeof data.off !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const off = data.off
        await this.mutateServer(serverId, (server) => {
          const nextOff = new Set(server.toolsOff ?? [])
          if (off) nextOff.add(toolName)
          else nextOff.delete(toolName)
          const rest = { ...server }
          delete rest.toolsOff
          return nextOff.size > 0 ? { ...rest, toolsOff: [...nextOff] } : rest
        })
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.setRun': {
        checkAllowedKeys(data, SET_RUN_KEYS)
        const serverId = validateServerId(data.serverId)
        const patchRun: McpRun = {}
        if (data.mode !== undefined) {
          if (typeof data.mode !== 'string' || !MCP_RUN_MODES.includes(data.mode as McpRunMode)) {
            throw new PreviewError('invalid_request')
          }
          patchRun.mode = data.mode as McpRunMode
        }
        if (data.idleMinutes !== undefined) {
          if (
            typeof data.idleMinutes !== 'number' ||
            !Number.isInteger(data.idleMinutes) ||
            data.idleMinutes < MCP_RUN_LIMITS.idleMinutes.min ||
            data.idleMinutes > MCP_RUN_LIMITS.idleMinutes.max
          ) {
            throw new PreviewError('invalid_request')
          }
          patchRun.idleMinutes = data.idleMinutes
        }
        if (data.startSeconds !== undefined) {
          if (
            typeof data.startSeconds !== 'number' ||
            !Number.isInteger(data.startSeconds) ||
            data.startSeconds < MCP_RUN_LIMITS.startSeconds.min ||
            data.startSeconds > MCP_RUN_LIMITS.startSeconds.max
          ) {
            throw new PreviewError('invalid_request')
          }
          patchRun.startSeconds = data.startSeconds
        }
        await this.mutateServer(serverId, (server) => {
          const merged: McpRun = { ...server.run, ...patchRun }
          const kept: McpRun = {}
          if (merged.mode && merged.mode !== MCP_RUN_DEFAULTS.mode) kept.mode = merged.mode
          if (merged.idleMinutes && merged.idleMinutes !== MCP_RUN_DEFAULTS.idleMinutes) {
            kept.idleMinutes = merged.idleMinutes
          }
          if (merged.startSeconds && merged.startSeconds !== MCP_RUN_DEFAULTS.startSeconds) {
            kept.startSeconds = merged.startSeconds
          }
          const rest = { ...server }
          delete rest.run
          return Object.keys(kept).length > 0 ? { ...rest, run: kept } : rest
        })
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.setProjects': {
        checkAllowedKeys(data, SET_PROJECTS_KEYS)
        const serverId = validateServerId(data.serverId)
        if (data.mode !== 'all' && data.mode !== 'only' && data.mode !== 'except') {
          throw new PreviewError('invalid_request')
        }
        const mode = data.mode
        let nextProjects: McpProjects | undefined
        if (mode !== 'all') {
          if (!Array.isArray(data.projectHandles) || data.projectHandles.length > 200) {
            throw new PreviewError('invalid_request')
          }
          const paths: string[] = []
          for (const handle of data.projectHandles) {
            if (typeof handle !== 'string' || !PROJECT_HANDLE_RE.test(handle)) {
              throw new PreviewError('invalid_request')
            }
            const resolved = this.projectHandles.get(handle)
            if (!resolved) throw new PreviewError('not_found')
            if (!paths.includes(resolved)) paths.push(resolved)
          }
          nextProjects = { mode, paths }
        }
        await this.mutateServer(serverId, (server) => {
          const rest = { ...server }
          delete rest.projects
          return nextProjects ? { ...rest, projects: nextProjects } : rest
        })
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.setEndpoint': {
        checkAllowedKeys(data, SET_ENDPOINT_KEYS)
        const serverId = validateServerId(data.serverId)
        await this.updateEndpoint(serverId, data)
        void this.ctx.port.request('market.checkMcp', { serverId }).catch(() => {})
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.setTerminal': {
        checkAllowedKeys(data, SET_TERMINAL_KEYS)
        const serverId = validateServerId(data.serverId)
        if (typeof data.terminal !== 'boolean') throw new PreviewError('invalid_request')
        const terminal = data.terminal
        await this.mutateServer(serverId, (server) => ({ ...server, terminal }))
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.setKeys': {
        checkAllowedKeys(data, SET_KEYS_KEYS)
        const serverId = validateServerId(data.serverId)
        const values = validateInputValues(data.values, true)
        if (Object.keys(values).length === 0) throw new PreviewError('invalid_request')
        await this.setServerKeys(serverId, values)
        void this.ctx.port.request('market.checkMcp', { serverId }).catch(() => {})
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.uninstall': {
        checkAllowedKeys(data, UNINSTALL_KEYS)
        const serverId = validateServerId(data.serverId)
        if (data.confirm !== true) throw new PreviewError('invalid_request')
        await this.uninstallServer(serverId)
        return { action: 'servers.uninstall', serverId, removed: true }
      }
      case 'servers.acceptTools': {
        checkAllowedKeys(data, ACCEPT_TOOLS_KEYS)
        const serverId = validateServerId(data.serverId)
        if (
          data.confirm !== true ||
          typeof data.handle !== 'string' ||
          !DIFF_HANDLE_RE.test(data.handle) ||
          !Array.isArray(data.names) ||
          data.names.length === 0 ||
          !data.names.every((n) => strictToolName(n) !== null)
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.acceptTools(serverId, data.handle, data.names as string[])
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.check': {
        checkAllowedKeys(data, SERVER_ID_ONLY_KEYS)
        const serverId = validateServerId(data.serverId)
        await this.ctx.port.request('market.checkMcp', { serverId })
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.reconnect': {
        checkAllowedKeys(data, SERVER_ID_ONLY_KEYS)
        const serverId = validateServerId(data.serverId)
        await this.reconnectServer(id, serverId)
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.stop': {
        checkAllowedKeys(data, STOP_KEYS)
        const serverId = validateServerId(data.serverId)
        if (
          typeof data.instanceHandle !== 'string' ||
          !INSTANCE_HANDLE_RE.test(data.instanceHandle)
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.stopInstance(serverId, data.instanceHandle)
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.oauthConnect': {
        checkAllowedKeys(data, SERVER_ID_ONLY_KEYS)
        const serverId = validateServerId(data.serverId)
        await this.connectOAuth(serverId)
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.oauthReopen': {
        checkAllowedKeys(data, SERVER_ID_ONLY_KEYS)
        const serverId = validateServerId(data.serverId)
        return this.reopenOAuth(serverId)
      }
      case 'servers.oauthCancel': {
        checkAllowedKeys(data, SERVER_ID_ONLY_KEYS)
        const serverId = validateServerId(data.serverId)
        await this.cancelOAuth(serverId)
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.oauthDisconnect': {
        checkAllowedKeys(data, OAUTH_DISCONNECT_KEYS)
        const serverId = validateServerId(data.serverId)
        if (data.confirm !== true) throw new PreviewError('invalid_request')
        await this.disconnectOAuth(serverId)
        return this.loadDetail(id, serverId, false)
      }
      case 'servers.calls': {
        checkAllowedKeys(data, CALLS_KEYS)
        const serverId = validateServerId(data.serverId)
        if (data.failed !== undefined && typeof data.failed !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const range =
          data.range === undefined
            ? 'day'
            : data.range === 'hour' ||
                data.range === 'day' ||
                data.range === 'week' ||
                data.range === 'month'
              ? data.range
              : null
        if (!range) throw new PreviewError('invalid_request')
        let query = ''
        if (data.query !== undefined) {
          if (typeof data.query !== 'string' || hasForbiddenChars(data.query)) {
            throw new PreviewError('invalid_request')
          }
          query = data.query.trim().slice(0, MAX_QUERY_CHARS)
        }
        const limit =
          data.limit === undefined
            ? 80
            : typeof data.limit === 'number' &&
                Number.isInteger(data.limit) &&
                data.limit >= 1 &&
                data.limit <= MAX_CALLS
              ? data.limit
              : null
        if (limit === null) throw new PreviewError('invalid_request')
        return this.loadCalls(serverId, data.failed === true, range, query, limit)
      }
      case 'servers.logs': {
        checkAllowedKeys(data, SERVER_ID_ONLY_KEYS)
        return this.loadLogs(id, validateServerId(data.serverId))
      }
      case 'servers.terminalList': {
        checkAllowedKeys(data, TERMINAL_LIST_KEYS)
        return {
          action: 'servers.terminalList',
          rows: await this.loadTerminalRows(),
        }
      }
      case 'servers.terminalPlan': {
        checkAllowedKeys(data, TERMINAL_TARGET_KEYS)
        if (!isTerminalTarget(data.target)) throw new PreviewError('invalid_request')
        return this.planTerminalOn(data.target)
      }
      case 'servers.terminalOn': {
        checkAllowedKeys(data, TERMINAL_ON_KEYS)
        if (
          data.confirm !== true ||
          !isTerminalTarget(data.target) ||
          typeof data.planHandle !== 'string' ||
          !TERMINAL_PLAN_HANDLE_RE.test(data.planHandle)
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.applyTerminalOn(data.target, data.planHandle)
        return {
          action: 'servers.terminalOn',
          target: data.target,
          rows: await this.loadTerminalRows(),
        }
      }
      case 'servers.terminalOffPlan': {
        checkAllowedKeys(data, TERMINAL_TARGET_KEYS)
        if (!isTerminalTarget(data.target)) throw new PreviewError('invalid_request')
        return this.planTerminalOff(data.target)
      }
      case 'servers.terminalOff': {
        checkAllowedKeys(data, TERMINAL_OFF_KEYS)
        if (data.confirm !== true || !isTerminalTarget(data.target)) {
          throw new PreviewError('invalid_request')
        }
        await this.ctx.port.request('market.mcpTerminalOff', { target: data.target })
        return {
          action: 'servers.terminalOff',
          target: data.target,
          rows: await this.loadTerminalRows(),
        }
      }
      case 'servers.terminalDrift': {
        checkAllowedKeys(data, TERMINAL_TARGET_KEYS)
        if (!isTerminalTarget(data.target)) throw new PreviewError('invalid_request')
        return this.loadTerminalDrift(data.target)
      }
      case 'servers.terminalResolve': {
        checkAllowedKeys(data, TERMINAL_RESOLVE_KEYS)
        if (data.confirm !== true || !isTerminalTarget(data.target) || !isRecord(data.choices)) {
          throw new PreviewError('invalid_request')
        }
        const choices: Record<string, McpTerminalChoice> = {}
        const entries = Object.entries(data.choices)
        if (entries.length === 0 || entries.length > 200) throw new PreviewError('invalid_request')
        for (const [name, choice] of entries) {
          if (
            name.length === 0 ||
            name.length > 128 ||
            hasForbiddenChars(name) ||
            (choice !== 'file' && choice !== 'kettu')
          ) {
            throw new PreviewError('invalid_request')
          }
          choices[name] = choice
        }
        await this.ctx.port.request('market.mcpTerminalResolve', { target: data.target, choices })
        return {
          action: 'servers.terminalResolve',
          target: data.target,
          rows: await this.loadTerminalRows(),
        }
      }
      case 'servers.terminalBackups': {
        checkAllowedKeys(data, TERMINAL_TARGET_KEYS)
        if (!isTerminalTarget(data.target)) throw new PreviewError('invalid_request')
        return this.loadTerminalBackups(data.target)
      }
      case 'servers.terminalRestore': {
        checkAllowedKeys(data, TERMINAL_RESTORE_KEYS)
        if (
          data.confirm === false ||
          (data.confirm !== undefined && typeof data.confirm !== 'boolean') ||
          !isTerminalTarget(data.target) ||
          typeof data.backupId !== 'string' ||
          !BACKUP_ID_RE.test(data.backupId)
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.ctx.port.request('market.mcpTerminalRestore', {
          target: data.target,
          backupId: data.backupId,
        })
        return {
          action: 'servers.terminalRestore',
          target: data.target,
          rows: await this.loadTerminalRows(),
        }
      }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  receive(event: HostEvent): void {
    if (this.closing || !event || typeof event !== 'object') return
    if (event.type === 'market.connectionChanged') {
      const serverId = event.serverId
      if (typeof serverId !== 'string' || !SAFE_MCP_ID.test(serverId)) return
      const conn = event.connection
      const connState = projectRawConnectionState(conn)
      const active = this.activeOAuth.get(serverId)
      if (event.loginId && this.cancelledLogins.has(event.loginId)) return
      if (active && event.loginId && active.loginId !== event.loginId) return

      if (connState === 'connected') {
        this.clearOAuthMemory(serverId, true)
        void this.ctx.port.request('market.checkMcp', { serverId }).catch(() => {})
        this.ctx.emit(0, {
          event: 'servers.oauth',
          serverId,
          connectionState: connState,
          oauth: null,
          removedFresh: false,
        })
      } else if (connState === 'error' || connState === 'needs-reconnect') {
        const hadActive = this.clearOAuthMemory(serverId, false)
        const removedFresh = hadActive?.fresh === true
        if (removedFresh) {
          void this.dropFreshServer(serverId)
        }
        const outcome: WireServerOAuthState = {
          phase: 'failed',
          kind: hadActive?.kind ?? null,
          openedOnHost: false,
          userCode: null,
          verificationLocation: null,
          expiresAt: null,
          errorCode: classifyOAuthError(undefined, conn),
        }
        this.oauthOutcomes.set(serverId, outcome)
        this.ctx.emit(0, {
          event: 'servers.oauth',
          serverId,
          connectionState: connState,
          oauth: outcome,
          removedFresh,
        })
      } else if (connState === 'disconnected') {
        const hadActive = this.clearOAuthMemory(serverId, true)
        const removedFresh = hadActive?.fresh === true
        if (removedFresh) {
          void this.dropFreshServer(serverId)
        }
        this.ctx.emit(0, {
          event: 'servers.oauth',
          serverId,
          connectionState: connState,
          oauth: null,
          removedFresh,
        })
      }
      return
    }
    if (event.type === 'market.mcpToolsChanged') {
      this.invalidateServerReviews(event.serverId)
      this.ctx.emit(0, { event: 'servers.changed', scope: 'tools' })
      return
    }
    if (event.type === 'market.mcpCheckChanged') {
      this.ctx.emit(0, { event: 'servers.changed', scope: 'checks' })
      return
    }
    if (event.type === 'market.discoveryChanged') {
      this.ctx.emit(0, { event: 'servers.changed', scope: 'terminal' })
      return
    }
    if (event.type === 'market.keysChanged') {
      this.ctx.emit(0, { event: 'servers.changed', scope: 'servers' })
    }
  }

  async close(): Promise<void> {
    this.closing = true
    const logins: string[] = []
    for (const active of this.activeOAuth.values()) {
      if (active.timer !== null) clearTimeout(active.timer)
      logins.push(active.loginId)
    }
    const bundleTokens: string[] = []
    for (const staged of this.stagedBundles.values()) {
      if (staged.timer !== null) clearTimeout(staged.timer)
      bundleTokens.push(staged.token)
    }
    this.activeOAuth.clear()
    this.oauthOutcomes.clear()
    this.stagedReviews.clear()
    this.stagedBundles.clear()
    this.instanceHandles.clear()
    this.terminalPlans.clear()
    await Promise.allSettled([
      ...logins.map((loginId) => this.ctx.port.request('market.cancelConnect', { loginId })),
      ...bundleTokens.map((token) => this.ctx.port.request('market.bundleCancel', { token })),
    ])
  }

  private async isCloudEnabled(): Promise<boolean> {
    if (this.remoteAdmin) {
      const part = await this.remoteAdmin.getSettings()
      if (part.marketplace?.mcp) this.remoteKeptCache = structuredClone(part.marketplace.mcp)
      return part.cloud?.enabled !== false || part.cloud?.marketplaceCatalog === true
    }
    return this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()
  }

  private async loadKeptServers(fresh = false): Promise<readonly MarketServer[]> {
    if (this.installer) return this.installer.servers()
    if (this.settings) return structuredClone(this.settings.snapshot().marketplace.mcp)
    if (this.remoteAdmin) {
      if (!fresh && this.remoteKeptCache) return structuredClone(this.remoteKeptCache)
      try {
        const part = await this.remoteAdmin.getSettings()
        this.remoteKeptCache = structuredClone(part.marketplace?.mcp ?? [])
        return structuredClone(this.remoteKeptCache)
      } catch {
        return this.remoteKeptCache ? structuredClone(this.remoteKeptCache) : []
      }
    }
    return []
  }

  private canMutate(): boolean {
    return Boolean(this.installer || this.settings || this.remoteAdmin)
  }

  private async applyRemoteMcpEdit(edit: ListEdit<MarketServer>): Promise<MarketServer[]> {
    if (!this.remoteAdmin) throw new PreviewError('operation_restricted')
    try {
      const updated = await this.remoteAdmin.updateSettings({ marketplace: { mcpEdit: edit } })
      const next = structuredClone(updated.marketplace?.mcp ?? [])
      this.remoteKeptCache = next
      return structuredClone(next)
    } catch (error) {
      const message =
        error instanceof Error
          ? error.message
          : isRecord(error) && typeof error.message === 'string'
            ? error.message
            : ''
      if (!NO_MCP_EDITS_RE.test(message)) {
        throw error instanceof PreviewError
          ? error
          : new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
      const current = await this.loadKeptServers(true)
      const replaced = applyListEdit([...current], edit)
      const updated = await this.remoteAdmin.updateSettings({ marketplace: { mcp: replaced } })
      const next = structuredClone(updated.marketplace?.mcp ?? replaced)
      this.remoteKeptCache = next
      return structuredClone(next)
    }
  }

  private async installServerEntry(
    entry: MarketServer,
    values: Record<string, string>,
    options?: { replace?: boolean },
  ): Promise<MarketServer> {
    if (this.installer) {
      return this.installer.installServer(entry, values, options)
    }
    const cleanValues = Object.fromEntries(
      Object.entries(values).filter(([, value]) => value !== ''),
    )
    if (this.remoteAdmin) {
      const current = await this.loadKeptServers(true)
      const existing = current.find((s) => s.id === entry.id)
      if (existing) {
        if (!options?.replace) throw new PreviewError('conflict')
        if (existing.source === 'plugin') throw new PreviewError('operation_restricted')
      }
      if (current.some((s) => s.id !== entry.id && s.name === entry.name)) {
        throw new PreviewError('conflict')
      }
      await this.applyRemoteMcpEdit({ put: [entry] })
      if (Object.keys(cleanValues).length > 0) {
        await this.remoteAdmin.setKeys({ serverId: entry.id, values: cleanValues })
      }
      return structuredClone(entry)
    }
    if (this.settings) {
      if (Object.keys(cleanValues).length > 0) {
        throw new PreviewError('operation_restricted')
      }
      let saved: MarketServer | null = null
      await this.settings.mutate((current) => {
        const existing = current.marketplace.mcp.find((s) => s.id === entry.id)
        if (existing) {
          if (!options?.replace) throw new PreviewError('conflict')
          if (existing.source === 'plugin') throw new PreviewError('operation_restricted')
        }
        if (current.marketplace.mcp.some((s) => s.id !== entry.id && s.name === entry.name)) {
          throw new PreviewError('conflict')
        }
        let patch: ReturnType<typeof validateSettingsPatch>
        try {
          patch = validateSettingsPatch({ marketplace: { mcpEdit: { put: [entry] } } })
        } catch {
          throw new PreviewError('invalid_request')
        }
        const validated = patch.marketplace?.mcpEdit?.put?.[0]
        if (!validated) throw new PreviewError('invalid_request')
        saved = structuredClone(validated)
        try {
          return mergeSettings(current, patch)
        } catch (error) {
          if (error instanceof SettingsError) throw new PreviewError('conflict')
          throw error
        }
      })
      if (!saved) throw new PreviewError('request_failed')
      return saved
    }
    throw new PreviewError('operation_restricted')
  }

  private async setServerKeys(
    serverId: string,
    values: Record<string, string | null>,
  ): Promise<void> {
    if (this.installer) {
      await this.installer.setKeys(serverId, values)
      return
    }
    if (this.remoteAdmin) {
      const current = await this.loadKeptServers(true)
      const existing = current.find((s) => s.id === serverId)
      if (!existing) throw new PreviewError('not_found')
      const allowed = new Set(specInputs(existing.spec).map((i) => i.name))
      const patchValues: Record<string, string | null> = {}
      for (const [key, val] of Object.entries(values)) {
        if (!allowed.has(key)) throw new PreviewError('invalid_request')
        patchValues[key] = val
      }
      await this.remoteAdmin.setKeys({ serverId, values: patchValues })
      return
    }
    throw new PreviewError('operation_restricted')
  }

  private resolveActiveSessionId(rowId: number): string | null {
    try {
      const sessionId = this.ctx.session(rowId)
      if (!sessionId || !this.ctx.listed(sessionId)) return null
      return sessionId
    } catch {
      return null
    }
  }

  private async mutateServer(
    serverId: string,
    updater: (current: MarketServer) => MarketServer,
  ): Promise<MarketServer> {
    if (this.installer) {
      return this.installer.updateServer(serverId, updater)
    }
    if (this.remoteAdmin) {
      const current = await this.loadKeptServers(true)
      const existing = current.find((s) => s.id === serverId)
      if (!existing) throw new PreviewError('not_found')
      const next = updater(structuredClone(existing))
      if (existing.source === 'plugin' && next.spec !== existing.spec) {
        throw new PreviewError('operation_restricted')
      }
      const list = await this.applyRemoteMcpEdit({ put: [next] })
      return list.find((s) => s.id === serverId) ?? next
    }
    if (!this.settings) throw new PreviewError('operation_restricted')
    let saved: MarketServer | null = null
    await this.settings.mutate((current) => {
      const existing = current.marketplace.mcp.find((s) => s.id === serverId)
      if (!existing) throw new PreviewError('not_found')
      const next = updater(structuredClone(existing))
      if (existing.source === 'plugin' && next.spec !== existing.spec) {
        throw new PreviewError('operation_restricted')
      }
      let patch: ReturnType<typeof validateSettingsPatch>
      try {
        patch = validateSettingsPatch({ marketplace: { mcpEdit: { put: [next] } } })
      } catch {
        throw new PreviewError('invalid_request')
      }
      const validated = patch.marketplace?.mcpEdit?.put?.[0]
      if (!validated) throw new PreviewError('invalid_request')
      saved = structuredClone(validated)
      try {
        return mergeSettings(current, patch)
      } catch (error) {
        if (error instanceof SettingsError) throw new PreviewError('conflict')
        throw error
      }
    })
    if (!saved) throw new PreviewError('request_failed')
    return saved
  }

  private async uninstallServer(serverId: string): Promise<void> {
    if (this.installer) {
      await this.installer.removeServer(serverId)
      this.clearOAuthMemory(serverId, true)
      this.invalidateServerReviews(serverId)
      return
    }
    if (this.remoteAdmin) {
      const current = await this.loadKeptServers(true)
      const existing = current.find((s) => s.id === serverId)
      if (!existing) throw new PreviewError('not_found')
      if (existing.source === 'plugin' || existing.id.startsWith('plugin:')) {
        throw new PreviewError('operation_restricted')
      }
      await this.applyRemoteMcpEdit({ remove: [existing.id] })
      this.clearOAuthMemory(serverId, true)
      this.invalidateServerReviews(serverId)
      return
    }
    if (!this.settings) throw new PreviewError('operation_restricted')
    await this.settings.mutate((current) => {
      const existing = current.marketplace.mcp.find((s) => s.id === serverId)
      if (!existing) throw new PreviewError('not_found')
      if (existing.source === 'plugin' || existing.id.startsWith('plugin:')) {
        throw new PreviewError('operation_restricted')
      }
      const patch = validateSettingsPatch({ marketplace: { mcpEdit: { remove: [existing.id] } } })
      return mergeSettings(current, patch)
    })
    this.clearOAuthMemory(serverId, true)
    this.invalidateServerReviews(serverId)
  }

  private async findCatalogServer(
    serverId: string,
    refresh: boolean,
  ): Promise<CatalogServer | null> {
    if (!refresh) {
      const cached = this.catalogCache.get(serverId)
      if (cached) return cached
    }
    try {
      const catalog = await this.ctx.port.request('market.catalog', {
        ...(refresh ? { refresh: true } : { cached: true }),
      })
      for (const section of catalog.sections ?? []) {
        for (const item of section.items ?? []) {
          if (item && typeof item.id === 'string' && SAFE_MCP_ID.test(item.id)) {
            this.catalogCache.set(item.id, item)
          }
        }
      }
    } catch {
      // Fall back to any cached entry or search below.
    }
    const found = this.catalogCache.get(serverId)
    if (found) return found
    if (!refresh) {
      try {
        const fresh = await this.ctx.port.request('market.catalog', {})
        for (const section of fresh.sections ?? []) {
          for (const item of section.items ?? []) {
            if (item && typeof item.id === 'string' && SAFE_MCP_ID.test(item.id)) {
              this.catalogCache.set(item.id, item)
            }
          }
        }
      } catch {
        // Ignore registry fetch failure; fall back to search below.
      }
    }
    const afterCatalog = this.catalogCache.get(serverId)
    if (afterCatalog) return afterCatalog
    try {
      const searchRes = await this.ctx.port.request('market.search', { query: serverId })
      for (const item of searchRes?.items ?? []) {
        if (item && typeof item.id === 'string' && SAFE_MCP_ID.test(item.id)) {
          this.catalogCache.set(item.id, item)
        }
      }
    } catch {
      // Ignore registry search failure; return cached if any.
    }
    return this.catalogCache.get(serverId) ?? null
  }

  private async searchRegistry(query: string): Promise<{
    action: 'servers.search'
    query: string
    items: {
      id: string
      title: string
      publisher: string
      official: boolean
      description: string
      version: string
      transport: 'http' | 'sse' | 'stdio' | 'node-stdio'
      hasOAuth: boolean
    }[]
  }> {
    const res = await this.ctx.port.request('market.search', { query })
    const items: {
      id: string
      title: string
      publisher: string
      official: boolean
      description: string
      version: string
      transport: 'http' | 'sse' | 'stdio' | 'node-stdio'
      hasOAuth: boolean
    }[] = []
    for (const item of (res?.items ?? []).slice(0, 60)) {
      if (!item || typeof item.id !== 'string' || !SAFE_MCP_ID.test(item.id)) continue
      this.catalogCache.set(item.id, item)
      items.push({
        id: item.id,
        title: sanitizeText(item.title, MAX_TITLE_CHARS),
        publisher: sanitizeText(item.publisher, 80),
        official: item.official === true,
        description: sanitizeText(item.description ?? '', MAX_DESC_CHARS),
        version: sanitizeText(item.version ?? '', 64),
        transport: projectTransport(item.spec),
        hasOAuth: item.spec.type === 'http' && item.spec.oauth !== undefined,
      })
    }
    return { action: 'servers.search', query, items }
  }

  private async fetchCommunityPage(
    listingId: string,
    refresh: boolean,
  ): Promise<CommunityListing | null> {
    if (!refresh) {
      const cached = this.communityCache.get(listingId)
      if (cached) return cached
    }
    if (!(await this.isCloudEnabled())) return null
    try {
      const page = await this.ctx.port.request('market.communityListing', { id: listingId })
      if (page && typeof page === 'object') {
        this.communityCache.set(listingId, page)
        return page
      }
    } catch {
      return this.communityCache.get(listingId) ?? null
    }
    return null
  }

  private registerProjectHandle(projectPath: string): string {
    const existing = this.projectPathToHandle.get(projectPath)
    if (existing) return existing
    const handle = `srvproj_${randomBytes(16).toString('hex')}`
    this.projectHandles.set(handle, projectPath)
    this.projectPathToHandle.set(projectPath, handle)
    return handle
  }

  private registerInstanceHandle(serverId: string, instanceId: string): string {
    for (const [handle, entry] of this.instanceHandles) {
      if (entry.serverId === serverId && entry.instanceId === instanceId) return handle
    }
    if (this.instanceHandles.size >= MAX_STAGED * 4) {
      const oldest = this.instanceHandles.keys().next().value
      if (oldest) this.instanceHandles.delete(oldest)
    }
    const handle = `srvinst_${randomBytes(16).toString('hex')}`
    this.instanceHandles.set(handle, { serverId, instanceId })
    return handle
  }

  private projectSpecSummary(
    spec: McpSpec,
    title: string,
    keysSet: readonly string[],
    canEditEndpoint: boolean,
  ): WireServerSpecSummary {
    const keySet = new Set(keysSet)
    const inputs: WireServerInput[] = specInputs(spec).map((input) => ({
      name: input.name,
      label: sanitizeText(formatServiceInputLabel(title, input), 120) || input.name,
      secret: input.secret === true,
      required: input.required === true,
      description: sanitizeText(input.description ?? '', 280),
      prefix: typeof input.prefix === 'string' && input.prefix ? input.prefix.slice(0, 64) : null,
      isSet: keySet.has(input.name),
    }))
    const rawRuns = specRuns(spec)
    const runsPreview =
      spec.type === 'http'
        ? redactMcpPreviewUrl(rawRuns)
        : sanitizeText(rawRuns, MAX_COMMAND_LINE_CHARS)
    const staticHeaders: WireStaticHeader[] =
      spec.type === 'http' && canEditEndpoint
        ? spec.headers
            .filter((h): h is { name: string; value: string } => !('input' in h))
            .slice(0, MAX_HEADERS)
            .map((h) => ({ name: h.name, value: h.value }))
        : []
    return {
      type: spec.type,
      transport: projectTransport(spec),
      runsPreview,
      commandLine: spec.type === 'stdio' ? formatMcpCommand(spec.command, spec.args) : null,
      url: spec.type === 'http' ? redactMcpPreviewUrl(spec.url) : null,
      staticHeaders,
      hasOAuth: spec.type === 'http' && spec.oauth !== undefined,
      oauthFlow: spec.type === 'http' && spec.oauth ? spec.oauth.flow : null,
      inputs,
    }
  }

  private invalidateServerReviews(serverId?: string): void {
    if (!serverId) {
      this.stagedReviews.clear()
      return
    }
    for (const [handle, review] of this.stagedReviews) {
      if (review.serverId === serverId) this.stagedReviews.delete(handle)
    }
  }

  private stageReview(serverId: string, digest: string, pendingNames: readonly string[]): string {
    this.invalidateServerReviews(serverId)
    if (this.stagedReviews.size >= MAX_STAGED) {
      const oldest = this.stagedReviews.keys().next().value
      if (oldest) this.stagedReviews.delete(oldest)
    }
    const handle = `srvdiff_${randomBytes(16).toString('hex')}`
    this.stagedReviews.set(handle, {
      handle,
      serverId,
      digest,
      pendingNames: new Set(pendingNames),
      createdAt: Date.now(),
    })
    return handle
  }

  private async loadAgentMap(): Promise<{
    list: { id: string; name: string }[]
    map: Map<string, string>
  }> {
    const list: { id: string; name: string }[] = []
    const map = new Map<string, string>()
    try {
      const agents = await this.ctx.port.request('agents.list', undefined)
      if (Array.isArray(agents)) {
        for (const item of agents) {
          if (!item || typeof item.id !== 'string') continue
          if (!isAgentId(item.id) || harnessOf(item.id) === 'fake-agent') continue
          if (item.uninstalled) continue
          const name = sanitizeText(item.name || item.id, 80) || item.id
          if (!map.has(item.id)) {
            map.set(item.id, name)
            list.push({ id: item.id, name })
          }
        }
      }
    } catch {
      // Fallback to agents.options or settings snapshot if agents.list unavailable.
    }
    if (list.length === 0) {
      try {
        const options = await this.ctx.port.request('agents.options', undefined)
        if (Array.isArray(options)) {
          for (const item of options) {
            if (!item || typeof item.agentId !== 'string') continue
            if (!isAgentId(item.agentId) || harnessOf(item.agentId) === 'fake-agent') continue
            if (!map.has(item.agentId)) {
              map.set(item.agentId, item.agentId)
              list.push({ id: item.agentId, name: item.agentId })
            }
          }
        }
      } catch {
        // Fallback to settings snapshot below.
      }
    }
    if (list.length === 0 && this.settings) {
      const snap = this.settings.snapshot()
      for (const agentId of Object.keys(snap.agents)) {
        if (!isAgentId(agentId) || harnessOf(agentId) === 'fake-agent') continue
        if (!map.has(agentId)) {
          map.set(agentId, agentId)
          list.push({ id: agentId, name: agentId })
        }
      }
    }
    return { list, map }
  }

  private async loadProjects(): Promise<{ handle: string; name: string; path: string }[]> {
    try {
      const projects = await this.ctx.port.request('projects.list', undefined)
      if (!Array.isArray(projects)) return []
      const out: { handle: string; name: string; path: string }[] = []
      for (const project of projects.slice(0, 200)) {
        if (!project || typeof project.path !== 'string' || !project.path) continue
        const handle = this.registerProjectHandle(project.path)
        const name = sanitizeText(project.name || safeFolderLabel(project.path), 80) || 'Project'
        out.push({ handle, name, path: project.path })
      }
      return out
    } catch {
      return []
    }
  }

  private async loadDetail(
    rowId: number,
    serverId: string,
    refreshCatalog: boolean,
  ): Promise<WireServerDetail> {
    const locale = this.ctx.locale()
    const installed = (await this.loadKeptServers(true)).find((s) => s.id === serverId) ?? null
    const listingId = listingIdOf(serverId)
    const activeSessionId = this.resolveActiveSessionId(rowId)

    const [
      [catalogItem, communityPage, agentsRes, projectsRes, terminalRes],
      [
        insightRes,
        connectionsRes,
        checksRes,
        toolChangesRes,
        keysRes,
        instancesRes,
        recentCallsRes,
        sessionServersRes,
      ],
    ] = await Promise.all([
      Promise.all([
        listingId ? Promise.resolve(null) : this.findCatalogServer(serverId, refreshCatalog),
        listingId ? this.fetchCommunityPage(listingId, refreshCatalog) : Promise.resolve(null),
        this.loadAgentMap(),
        this.loadProjects(),
        this.ctx.port.request('market.mcpTerminal', undefined).catch(() => [] as McpTerminalRow[]),
      ]),
      Promise.all([
        installed
          ? Promise.allSettled([this.ctx.port.request('market.mcpInsight', { serverId })]).then(
              ([r]) => settled(r),
            )
          : Promise.resolve({ value: null as McpServerInsight[] | null, ok: true }),
        installed
          ? Promise.allSettled([this.ctx.port.request('market.connections', undefined)]).then(
              ([r]) => settled(r),
            )
          : Promise.resolve({ value: null as MarketConnections | null, ok: true }),
        installed
          ? Promise.allSettled([this.ctx.port.request('market.mcpChecks', undefined)]).then(([r]) =>
              settled(r),
            )
          : Promise.resolve({ value: null as Record<string, McpCheck> | null, ok: true }),
        installed
          ? Promise.allSettled([this.ctx.port.request('market.mcpToolChanges', undefined)]).then(
              ([r]) => settled(r),
            )
          : Promise.resolve({ value: null as McpToolChanges[] | null, ok: true }),
        installed
          ? Promise.allSettled([this.ctx.port.request('market.keys', undefined)]).then(([r]) =>
              settled(r),
            )
          : Promise.resolve({ value: null as MarketKeyState | null, ok: true }),
        installed
          ? Promise.allSettled([this.ctx.port.request('market.mcpInstances', { serverId })]).then(
              ([r]) => settled(r),
            )
          : Promise.resolve({ value: null as McpInstanceInfo[] | null, ok: true }),
        installed
          ? Promise.allSettled([
              this.ctx.port.request('market.mcpCalls', {
                serverId,
                failed: false,
                since: Date.now() - RECENT_CALL_WINDOW_MS,
                limit: 1,
              }),
            ]).then(([r]) => settled(r))
          : Promise.resolve({ value: null as { calls: McpCallRecord[] } | null, ok: true }),
        installed && activeSessionId
          ? Promise.allSettled([
              this.ctx.port.request('sessions.mcpServers', { sessionId: activeSessionId }),
            ]).then(([r]) => settled(r))
          : Promise.resolve({ value: null as SessionMcpServer[] | null, ok: true }),
      ]),
    ])

    const communityListed =
      communityPage?.state === 'listed' && communityPage.listing.kind === 'mcp-server'
        ? communityPage
        : null
    const communityServer = communityListed?.server ?? null
    const effectiveCatalog = catalogItem ?? communityServer

    const terminalRows = Array.isArray(terminalRes) ? terminalRes : []
    const activeTargets = terminalRows
      .filter((row) => row && row.on)
      .map((row) => ({
        target: row.target,
        label: terminalTargetLabel(row.target, agentsRes.map),
      }))
    const terminalSummary: WireTerminalSummary = {
      activeCount: activeTargets.length,
      totalCount: terminalRows.length,
      activeTargets,
    }

    const availableProjects: WireAvailableProject[] = projectsRes.map((p) => ({
      handle: p.handle,
      name: p.name,
    }))

    if (!installed && !effectiveCatalog) {
      return {
        action: 'servers.detail',
        kind: 'missing',
        serverId,
        listingId,
        title: serverId,
        publisher: '',
        official: false,
        description: '',
        version: null,
        updated: null,
        brand: null,
        websiteHost: null,
        repositoryHost: null,
        spec: null,
        installed: null,
        status: null,
        tools: null,
        toolChanges: null,
        instances: [],
        sessionState: null,
        oauth: null,
        availableAgents: agentsRes.list.map((a) => ({
          id: a.id,
          name: a.name,
          carry: null,
          tokens: null,
        })),
        availableProjects,
        terminalSummary,
        hasBundle: Boolean(communityListed?.bundle),
        bundle: summarizeBundleRef(communityListed?.bundle),
        canMutate: this.canMutate(),
      }
    }

    const title = sanitizeText(
      installed?.title ??
        (communityListed ? communityName(communityListed.listing, locale) : null) ??
        effectiveCatalog?.title ??
        serverId,
      MAX_TITLE_CHARS,
    )
    const publisher = sanitizeText(
      communityListed
        ? `@${communityListed.listing.handle}`
        : (effectiveCatalog?.publisher ??
            (installed?.source === 'manual' ? 'Manual' : 'MCP Registry')),
      80,
    )
    const description = sanitizeText(
      (communityListed ? communityDescription(communityListed.listing, locale) : null) ??
        effectiveCatalog?.description ??
        '',
      MAX_DESC_CHARS,
    )
    const official = Boolean(communityListed?.listing.official ?? effectiveCatalog?.official)
    const brand = effectiveCatalog?.brand ?? null
    const websiteHost = safeHostOf(effectiveCatalog?.website)
    const repositoryHost = safeHostOf(effectiveCatalog?.repository)
    const updated = safeDateString(communityListed?.listing.updatedAt ?? effectiveCatalog?.updated)

    if (!installed) {
      const cat = effectiveCatalog!
      const detected = this.detectedOAuth.get(serverId)
      const effectiveSpec: McpSpec =
        cat.spec.type === 'http' && !cat.spec.oauth && detected
          ? { ...cat.spec, oauth: detected }
          : cat.spec
      return {
        action: 'servers.detail',
        kind: 'catalog',
        serverId,
        listingId,
        title,
        publisher,
        official,
        description,
        version: cat.version || null,
        updated,
        brand,
        websiteHost,
        repositoryHost,
        spec: this.projectSpecSummary(effectiveSpec, title, [], false),
        installed: null,
        status: null,
        tools: null,
        toolChanges: null,
        instances: [],
        sessionState: null,
        oauth: this.oauthStateFor(serverId),
        availableAgents: agentsRes.list.map((a) => ({
          id: a.id,
          name: a.name,
          carry: null,
          tokens: null,
        })),
        availableProjects,
        terminalSummary,
        hasBundle: Boolean(communityListed?.bundle),
        bundle: summarizeBundleRef(communityListed?.bundle),
        canMutate: this.canMutate(),
      }
    }

    const insightList = Array.isArray(insightRes.value) ? insightRes.value : []
    const insight = insightList.find((e) => e.serverId === serverId) ?? null
    const connections = isRecord(connectionsRes.value)
      ? (connectionsRes.value as MarketConnections)
      : {}
    const checks = isRecord(checksRes.value) ? (checksRes.value as Record<string, McpCheck>) : {}
    const allToolChanges = Array.isArray(toolChangesRes.value) ? toolChangesRes.value : []
    const keys = isRecord(keysRes.value) ? (keysRes.value as MarketKeyState) : {}
    const keysSet = Array.isArray(keys[serverId]) ? keys[serverId] : []

    const fromPlugin = installed.source === 'plugin' || installed.id.startsWith('plugin:')
    const canEditEndpoint =
      !fromPlugin &&
      (installed.spec.type === 'stdio' ||
        (installed.spec.type === 'http' && installed.source === 'manual'))
    const canUninstall = !fromPlugin

    const latestVersion = communityListed?.listing.version ?? effectiveCatalog?.version ?? null
    const updateVersion =
      !fromPlugin && isNewerVersion(latestVersion, installed.version) ? latestVersion : null

    const selectedProjectHandles = (installed.projects?.paths ?? []).map((p) =>
      this.registerProjectHandle(p),
    )

    const wireInstalled: WireInstalledServer = {
      id: installed.id,
      name: installed.name,
      title: installed.title,
      source: installed.source,
      version: installed.version,
      on: installed.on,
      agents: installed.agents === 'all' ? 'all' : [...installed.agents],
      run: runOf(installed),
      toolsOff: [...(installed.toolsOff ?? [])],
      projects: {
        mode: installed.projects?.mode ?? 'all',
        selectedHandles: selectedProjectHandles,
      },
      terminal: installed.terminal !== false,
      fromPlugin,
      canEditEndpoint,
      canUninstall,
      keysSet,
      updateVersion,
    }

    const conn = Object.hasOwn(connections, serverId) ? connections[serverId] : undefined
    const check = Object.hasOwn(checks, serverId) ? checks[serverId] : undefined
    const changes = insight?.changes ?? allToolChanges.find((c) => c.serverId === serverId) ?? null
    const { runState, instances: runningCount } = projectRunState(insight?.state)
    const lastCall = recentCallsRes.value?.calls?.[0] ?? null

    const status: WireServerStatus = {
      runState,
      instances: runningCount,
      toolsCount: Array.isArray(insight?.tools) ? insight.tools.length : null,
      activeToolsCount: Array.isArray(insight?.tools)
        ? insight.tools.filter((t) => !t.off && !t.held).length
        : null,
      connectionState: projectRawConnectionState(conn),
      connectionAccount:
        conn && conn.state === 'connected' && typeof conn.account === 'string'
          ? sanitizeText(conn.account, 120)
          : null,
      checkState:
        check &&
        (check.state === 'checking' ||
          check.state === 'connected' ||
          check.state === 'needs-sign-in' ||
          check.state === 'project-only' ||
          check.state === 'error')
          ? check.state
          : null,
      checkReason:
        check && 'reason' in check && typeof check.reason === 'string'
          ? sanitizeText(check.reason, 240)
          : null,
      pendingToolChanges: changedCount(changes),
      lastUsedAt: safeTimestamp(lastCall?.at),
      lastUsedAgentId: lastCall?.agentId && isAgentId(lastCall.agentId) ? lastCall.agentId : null,
    }

    const tools: WireServerTool[] | null = Array.isArray(insight?.tools)
      ? insight.tools.map((tool: McpToolInfo) => ({
          name: tool.name,
          summary: sanitizeText(tool.summary, 240),
          bytes: nonNegInt(tool.bytes),
          tags: Array.isArray(tool.tags)
            ? tool.tags.filter(
                (tag): tag is 'read-only' | 'changes' | 'deletes' =>
                  tag === 'read-only' || tag === 'changes' || tag === 'deletes',
              )
            : [],
          off: tool.off === true,
          change: tool.change === 'added' || tool.change === 'changed' ? tool.change : null,
          held: tool.held === true,
        }))
      : null

    let toolChanges: WireServerToolChanges | null = null
    const hasChanges =
      changedCount(changes) > 0 ||
      (changes?.removed?.length ?? 0) > 0 ||
      Boolean(insight?.tools?.some((t) => Boolean(t.change) || t.held))
    if (hasChanges) {
      let diffs: WireServerToolDiff[] = []
      let truncated = false
      let diffReviewHandle: string | null = null
      try {
        const rawDiffs = await this.ctx.port.request('market.mcpToolDiff', { serverId })
        if (Array.isArray(rawDiffs) && rawDiffs.length > 0) {
          const projected = projectToolDiffs(rawDiffs)
          diffs = projected.diffs
          truncated = projected.truncated
          if (projected.pendingNames.length > 0 && !projected.truncated) {
            diffReviewHandle = this.stageReview(
              serverId,
              toolDiffDigest(rawDiffs),
              projected.pendingNames,
            )
          }
        }
      } catch {
        truncated = true
      }
      toolChanges = {
        guard:
          changes?.guard === 'hold' || changes?.guard === 'note' || changes?.guard === 'by-agent'
            ? changes.guard
            : null,
        added: changes?.added ?? [],
        changed: changes?.changed ?? [],
        removed: changes?.removed ?? [],
        diffs,
        truncated,
        diffReviewHandle,
      }
    } else {
      this.invalidateServerReviews(serverId)
    }

    const rawInstances = Array.isArray(instancesRes.value) ? instancesRes.value : []
    const instances: WireServerInstance[] = rawInstances.map((inst) => ({
      handle: this.registerInstanceHandle(serverId, inst.id),
      sharing:
        inst.sharing === 'session' ||
        inst.sharing === 'folder' ||
        inst.sharing === 'all' ||
        inst.sharing === 'link'
          ? inst.sharing
          : 'session',
      running: inst.running === true,
      forCurrentSession: Boolean(activeSessionId && inst.sessionId === activeSessionId),
      folderLabel: safeFolderLabel(inst.folder),
      startedAt: safeTimestamp(inst.startedAt),
      lastCallAt: safeTimestamp(inst.lastCallAt),
      stopsAt: safeTimestamp(inst.stopsAt),
    }))

    const rawSessionServers = Array.isArray(sessionServersRes.value) ? sessionServersRes.value : []
    const sessionEntry = rawSessionServers.find((s) => s.serverId === serverId) ?? null
    const sessionState: WireServerSessionState | null = sessionEntry
      ? {
          ...projectRunState(sessionEntry.state),
          tools:
            typeof sessionEntry.tools === 'number' && Number.isFinite(sessionEntry.tools)
              ? nonNegInt(sessionEntry.tools)
              : null,
          tokens:
            typeof sessionEntry.tokens === 'number' && Number.isFinite(sessionEntry.tokens)
              ? nonNegInt(sessionEntry.tokens)
              : null,
          off: sessionEntry.off === true,
          routed: sessionEntry.routed === true,
          project: sessionEntry.project === true,
        }
      : null

    const costByAgent = new Map(
      (insight?.agents ?? []).map((a) => [a.agentId, { carry: a.carry, tokens: a.tokens }]),
    )
    const availableAgents: WireAvailableAgent[] = agentsRes.list.map((a) => {
      const cost = costByAgent.get(a.id as AgentId)
      return {
        id: a.id,
        name: a.name,
        carry: cost?.carry ?? null,
        tokens: cost ? nonNegInt(cost.tokens) : null,
      }
    })
    for (const [agentId, cost] of costByAgent) {
      if (!agentsRes.map.has(agentId) && harnessOf(agentId) !== 'fake-agent') {
        availableAgents.push({
          id: agentId,
          name: agentId,
          carry: cost.carry,
          tokens: nonNegInt(cost.tokens),
        })
      }
    }

    return {
      action: 'servers.detail',
      kind: 'installed',
      serverId,
      listingId,
      title,
      publisher,
      official,
      description,
      version: installed.version ?? effectiveCatalog?.version ?? null,
      updated,
      brand,
      websiteHost,
      repositoryHost,
      spec: this.projectSpecSummary(installed.spec, title, keysSet, canEditEndpoint),
      installed: wireInstalled,
      status,
      tools,
      toolChanges,
      instances,
      sessionState,
      oauth: this.oauthStateFor(serverId),
      availableAgents,
      availableProjects,
      terminalSummary,
      hasBundle: Boolean(communityListed?.bundle),
      bundle: summarizeBundleRef(communityListed?.bundle),
      canMutate: this.canMutate(),
    }
  }

  private async loadCommunity(
    rowId: number,
    listingId: string,
    refresh: boolean,
  ): Promise<WireCommunityServerDetail> {
    if (!(await this.isCloudEnabled())) {
      throw new PreviewError('operation_restricted')
    }
    const locale = this.ctx.locale()
    const [page, agentsRes] = await Promise.all([
      this.fetchCommunityPage(listingId, refresh),
      this.loadAgentMap(),
    ])
    const availableAgents = agentsRes.list.map((a) => ({ id: a.id, name: a.name }))
    if (!page) {
      return {
        action: 'servers.community',
        listingId,
        state: 'gone',
        handle: null,
        slug: null,
        name: listingId,
        description: '',
        about: null,
        kind: null,
        official: false,
        version: null,
        installs: null,
        updatedAt: null,
        hasServer: false,
        hasBundle: false,
        bundle: null,
        canMutate: this.canMutate(),
        availableAgents,
        serverDetail: null,
      }
    }
    if (page.state !== 'listed') {
      return {
        action: 'servers.community',
        listingId,
        state: page.state,
        handle: null,
        slug: null,
        name: listingId,
        description: '',
        about: null,
        kind: null,
        official: false,
        version: null,
        installs: null,
        updatedAt: null,
        hasServer: false,
        hasBundle: false,
        bundle: null,
        canMutate: this.canMutate(),
        availableAgents,
        serverDetail: null,
      }
    }
    const listing = page.listing
    if (listing.kind !== 'mcp-server') {
      throw new PreviewError('operation_restricted')
    }
    const serverId = kettuId(listingId)
    const kept = await this.loadKeptServers(true)
    const serverDetail =
      page.server || kept.some((s) => s.id === serverId)
        ? await this.loadDetail(rowId, serverId, false)
        : null
    const handle =
      typeof listing.handle === 'string' && HANDLE.test(listing.handle) ? listing.handle : null
    const aboutText = communityAbout(listing, locale)
    return {
      action: 'servers.community',
      listingId,
      state: 'listed',
      handle,
      slug: sanitizeText(listing.slug, 80) || null,
      name: sanitizeText(communityName(listing, locale), MAX_TITLE_CHARS) || listingId,
      description: sanitizeText(communityDescription(listing, locale) ?? '', MAX_DESC_CHARS),
      about: aboutText ? sanitizeMultiline(aboutText, MAX_ABOUT_CHARS).text : null,
      kind: listing.kind,
      official: listing.official === true,
      version: listing.version || null,
      installs:
        typeof listing.installs === 'number' &&
        Number.isSafeInteger(listing.installs) &&
        listing.installs >= 0
          ? listing.installs
          : null,
      updatedAt: safeDateString(listing.updatedAt),
      hasServer: Boolean(page.server),
      hasBundle: Boolean(page.bundle),
      bundle: summarizeBundleRef(page.bundle),
      canMutate: this.canMutate(),
      availableAgents,
      serverDetail,
    }
  }

  private async probeSignIn(
    url: string,
    headers: { name: string; value: string }[],
  ): Promise<McpOAuth | null> {
    try {
      const res = await this.ctx.port.request('market.detectSignIn', { url, headers })
      const oauth = res?.oauth
      if (oauth && (oauth.flow === 'browser' || oauth.flow === 'device')) {
        return { flow: oauth.flow }
      }
      return null
    } catch {
      return null
    }
  }

  private async detectServerSignIn(
    rowId: number,
    serverId: string,
    autoConnect: boolean,
  ): Promise<{
    action: 'servers.detectSignIn'
    serverId: string
    detected: boolean
    oauthFlow: 'browser' | 'device' | null
    detail: WireServerDetail
  }> {
    const installed = (await this.loadKeptServers(true)).find((s) => s.id === serverId) ?? null
    if (installed) {
      if (installed.spec.type !== 'http') throw new PreviewError('invalid_request')
      const res = await this.ctx.port.request('market.detectSignIn', {
        url: installed.spec.url,
        headers: [],
      })
      const oauth =
        res?.oauth && (res.oauth.flow === 'browser' || res.oauth.flow === 'device')
          ? ({ flow: res.oauth.flow } as McpOAuth)
          : null
      if (oauth) {
        await this.mutateServer(serverId, (cur) =>
          cur.spec.type === 'http' ? { ...cur, spec: { ...cur.spec, oauth } } : cur,
        )
        if (autoConnect) {
          await this.connectOAuth(serverId, { fresh: false })
        }
      }
      return {
        action: 'servers.detectSignIn',
        serverId,
        detected: oauth !== null,
        oauthFlow: oauth?.flow ?? null,
        detail: await this.loadDetail(rowId, serverId, false),
      }
    }

    const listingId = listingIdOf(serverId)
    let httpUrl: string | null = null
    if (listingId) {
      const page = await this.fetchCommunityPage(listingId, false)
      if (
        page?.state === 'listed' &&
        page.listing.kind === 'mcp-server' &&
        page.server?.spec.type === 'http'
      ) {
        httpUrl = page.server.spec.url
      }
    } else {
      const cat = await this.findCatalogServer(serverId, false)
      if (cat?.spec.type === 'http') {
        httpUrl = cat.spec.url
      }
    }
    if (!httpUrl) throw new PreviewError('not_found')

    const res = await this.ctx.port.request('market.detectSignIn', {
      url: httpUrl,
      headers: [],
    })
    const oauth =
      res?.oauth && (res.oauth.flow === 'browser' || res.oauth.flow === 'device')
        ? ({ flow: res.oauth.flow } as McpOAuth)
        : null
    if (oauth) {
      this.detectedOAuth.set(serverId, oauth)
    } else {
      this.detectedOAuth.delete(serverId)
    }
    return {
      action: 'servers.detectSignIn',
      serverId,
      detected: oauth !== null,
      oauthFlow: oauth?.flow ?? null,
      detail: await this.loadDetail(rowId, serverId, false),
    }
  }

  private async detectUrlSignIn(
    rawUrl: unknown,
    rawHeaders: unknown,
  ): Promise<{
    action: 'servers.detectSignIn'
    serverId: null
    detected: boolean
    oauthFlow: 'browser' | 'device' | null
    detail: null
  }> {
    if (typeof rawUrl !== 'string' || rawUrl.length === 0 || rawUrl.length > MAX_URL_CHARS) {
      throw new PreviewError('invalid_request')
    }
    const trimmedUrl = rawUrl.trim()
    const parsed = URL.parse(trimmedUrl)
    if (
      !parsed ||
      (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') ||
      !parsed.hostname ||
      /\s/.test(trimmedUrl)
    ) {
      throw new PreviewError('invalid_request')
    }
    const headers: { name: string; value: string }[] = []
    if (rawHeaders !== undefined) {
      if (!Array.isArray(rawHeaders) || rawHeaders.length > MAX_HEADERS) {
        throw new PreviewError('invalid_request')
      }
      for (const h of rawHeaders) {
        if (
          !isRecord(h) ||
          typeof h.name !== 'string' ||
          typeof h.value !== 'string' ||
          h.value.length > MAX_HEADER_VALUE_CHARS ||
          /[\0\r\n]/.test(h.value)
        ) {
          throw new PreviewError('invalid_request')
        }
        const name = h.name.trim()
        if (!name) continue
        if (!HEADER_NAME_RE.test(name)) throw new PreviewError('invalid_request')
        headers.push({ name, value: h.value })
      }
    }
    const res = await this.ctx.port.request('market.detectSignIn', {
      url: trimmedUrl,
      headers,
    })
    const oauth =
      res?.oauth && (res.oauth.flow === 'browser' || res.oauth.flow === 'device')
        ? ({ flow: res.oauth.flow } as McpOAuth)
        : null
    return {
      action: 'servers.detectSignIn',
      serverId: null,
      detected: oauth !== null,
      oauthFlow: oauth?.flow ?? null,
      detail: null,
    }
  }

  private async installCatalogServer(
    rowId: number,
    serverId: string,
    agents: 'all' | AgentId[],
    values: Record<string, string>,
    connectOAuth: boolean,
    detectSignIn?: boolean,
  ): Promise<WireServerDetail> {
    const catalogItem = await this.findCatalogServer(serverId, false)
    if (!catalogItem) throw new PreviewError('not_found')

    const spec: McpSpec = structuredClone(catalogItem.spec)
    let discoveredOAuth = false
    if (spec.type === 'http' && !spec.oauth) {
      const cached = this.detectedOAuth.get(catalogItem.id)
      if (cached) {
        spec.oauth = cached
        discoveredOAuth = true
      } else {
        const shouldProbe =
          detectSignIn === true ||
          (detectSignIn !== false &&
            specInputs(spec).every((i) => !i.required) &&
            Object.keys(values).length === 0)
        if (shouldProbe) {
          const found = await this.probeSignIn(spec.url, [])
          if (found) {
            spec.oauth = found
            discoveredOAuth = true
          }
        }
      }
    }

    const kept = (await this.loadKeptServers(true)).filter((s) => s.id !== catalogItem.id)
    const entry: MarketServer = {
      id: catalogItem.id,
      name: serverName(catalogItem.id, kept),
      title: catalogItem.title,
      source: 'registry',
      version: catalogItem.version || null,
      spec,
      agents,
      on: true,
    }

    await this.installServerEntry(entry, values)
    this.detectedOAuth.delete(entry.id)
    if (entry.spec.type === 'http' && entry.spec.oauth && (connectOAuth || discoveredOAuth)) {
      await this.connectOAuth(entry.id, { fresh: true })
    } else {
      void this.ctx.port.request('market.checkMcp', { serverId: entry.id }).catch(() => {})
    }
    return this.loadDetail(rowId, entry.id, false)
  }

  private async installCommunityServer(
    rowId: number,
    listingId: string,
    agents: 'all' | AgentId[],
    values: Record<string, string>,
    connectOAuth: boolean,
    isUpdate: boolean,
    detectSignIn?: boolean,
  ): Promise<WireServerDetail> {
    if (!(await this.isCloudEnabled())) throw new PreviewError('operation_restricted')
    const page = await this.fetchCommunityPage(listingId, true)
    if (page?.state === 'listed' && page.listing.kind !== 'mcp-server') {
      throw new PreviewError('operation_restricted')
    }
    if (!page || page.state !== 'listed' || !page.server || page.listing.installable === false) {
      throw new PreviewError('not_found')
    }
    const serverId = kettuId(listingId)
    const kept = await this.loadKeptServers(true)
    const existing = kept.find((s) => s.id === serverId) ?? null
    const others = kept.filter((s) => s.id !== serverId)

    const spec: McpSpec = structuredClone(page.server.spec)
    let discoveredOAuth = false
    if (spec.type === 'http' && !spec.oauth) {
      const cached = this.detectedOAuth.get(serverId)
      if (cached) {
        spec.oauth = cached
        discoveredOAuth = true
      } else {
        const shouldProbe =
          detectSignIn === true ||
          (detectSignIn !== false &&
            !isUpdate &&
            specInputs(spec).every((i) => !i.required) &&
            Object.keys(values).length === 0)
        if (shouldProbe) {
          const found = await this.probeSignIn(spec.url, [])
          if (found) {
            spec.oauth = found
            discoveredOAuth = true
          }
        }
      }
    }

    const entry: MarketServer =
      existing && isUpdate
        ? {
            ...structuredClone(existing),
            title: page.server.title,
            version: page.server.version || page.listing.version || null,
            spec,
          }
        : {
            id: serverId,
            name: serverName(page.server.title, others),
            title: page.server.title,
            source: 'kettu',
            version: page.server.version || page.listing.version || null,
            spec,
            agents,
            on: true,
          }

    await this.installServerEntry(entry, values, { replace: isUpdate })
    this.detectedOAuth.delete(entry.id)
    if (
      entry.spec.type === 'http' &&
      entry.spec.oauth &&
      (connectOAuth || (!isUpdate && discoveredOAuth))
    ) {
      await this.connectOAuth(entry.id, { fresh: !isUpdate && !existing })
    } else {
      void this.ctx.port.request('market.checkMcp', { serverId: entry.id }).catch(() => {})
    }
    return this.loadDetail(rowId, entry.id, false)
  }

  private async cancelBundleHandle(handle: string): Promise<void> {
    const staged = this.stagedBundles.get(handle)
    if (!staged) return
    this.stagedBundles.delete(handle)
    if (staged.timer !== null) clearTimeout(staged.timer)
    await this.ctx.port.request('market.bundleCancel', { token: staged.token }).catch(() => {})
  }

  private stageBundlePlan(
    plan: BundlePlan,
    source: 'community' | 'local',
    listingId: string | null,
    update: boolean,
    keptEnvKeys: ReadonlySet<string>,
  ): string | null {
    if (plan.blocked || typeof plan.token !== 'string' || !plan.token) {
      return null
    }
    if (this.stagedBundles.size >= MAX_STAGED) {
      const oldest = this.stagedBundles.keys().next().value
      if (oldest) void this.cancelBundleHandle(oldest)
    }
    const handle = `srvbun_${randomBytes(16).toString('hex')}`
    const timer = setTimeout(() => {
      void this.cancelBundleHandle(handle)
    }, BUNDLE_TTL_MS)
    timer.unref?.()
    this.stagedBundles.set(handle, {
      handle,
      token: plan.token,
      source,
      listingId,
      update,
      plan,
      keptEnvKeys: new Set(keptEnvKeys),
      createdAt: Date.now(),
      timer,
    })
    return handle
  }

  private projectBundlePlan(
    plan: BundlePlan,
    handle: string | null,
    source: 'community' | 'local',
    listingId: string | null,
    update: boolean,
    keptEnvKeys: ReadonlySet<string>,
    availableAgents: { id: string; name: string }[],
  ): WireBundlePlan {
    const inputs: WireBundleInput[] = (Array.isArray(plan.inputs) ? plan.inputs : []).map(
      (input) => {
        const previousRaw =
          !input.secret && plan.previous && typeof plan.previous[input.key] === 'string'
            ? plan.previous[input.key]!
            : null
        const defaultRaw = !input.secret && typeof input.default === 'string' ? input.default : null
        return {
          key: input.key,
          title: sanitizeText(input.title || input.key, 120) || input.key,
          description: sanitizeText(input.description ?? '', 400),
          type: input.type,
          secret: input.secret === true,
          required: input.required === true,
          multiple: input.multiple === true,
          defaultValue: defaultRaw
            ? sanitizeMultiline(defaultRaw, MAX_BUNDLE_VALUE_CHARS).text
            : null,
          previousValue: previousRaw
            ? sanitizeMultiline(previousRaw, MAX_BUNDLE_VALUE_CHARS).text
            : null,
          min: typeof input.min === 'number' && Number.isFinite(input.min) ? input.min : null,
          max: typeof input.max === 'number' && Number.isFinite(input.max) ? input.max : null,
          env: typeof input.env === 'string' && input.env ? input.env : null,
          args: input.args === true,
          keptInStore: Boolean(input.env && keptEnvKeys.has(input.env)),
        }
      },
    )
    return {
      handle,
      source,
      listingId,
      update,
      name: sanitizeText(plan.name, MAX_TITLE_CHARS) || 'MCP Bundle',
      version: sanitizeText(plan.version, 64),
      type: plan.type,
      runs: sanitizeText(plan.runs, MAX_COMMAND_LINE_CHARS),
      blocked:
        typeof plan.blocked === 'string' && plan.blocked ? sanitizeText(plan.blocked, 400) : null,
      inputs,
      availableAgents,
      canMutate: this.canMutate(),
    }
  }

  private resolveBundleServerEntry(
    server: CatalogServer,
    kept: readonly MarketServer[],
    agents: 'all' | AgentId[],
    isUpdate: boolean,
  ): { entry: MarketServer; replace: boolean } {
    const isCommunity = listingIdOf(server.id) !== null
    let targetId = server.id
    let targetSource: MarketServer['source'] = isCommunity ? 'kettu' : 'registry'

    if (!isCommunity && LOCAL_BUNDLE_ID_RE.test(server.id)) {
      // Upstream `settings-schema.ts` currently validates `registry` IDs with `owner/name`
      // (`REGISTRY_NAME`) and rejects `local-mcpb:*`; probe schema support first and fall back
      // to a deterministic `manual:<uuid>` when needed so local `.mcpb` bundles persist cleanly
      // while `bundles.ts` sweep retains their unpacked folder via `spec.command`/`spec.args`.
      const probe: MarketServer = {
        id: server.id,
        name: serverName(server.title || server.id, kept),
        title: server.title,
        source: 'registry',
        version: server.version || null,
        spec: structuredClone(server.spec),
        agents,
        on: true,
      }
      let nativeSupported = false
      try {
        validateSettingsPatch({ marketplace: { mcpEdit: { put: [probe] } } })
        nativeSupported = true
      } catch {
        // Keep fallback to deterministic manual UUID when settings-schema rejects local-mcpb IDs.
      }
      if (!nativeSupported) {
        targetId = deterministicManualIdForLocalBundle(server.id)
        targetSource = 'manual'
      }
    }

    const existing = kept.find((s) => s.id === targetId) ?? null
    const others = kept.filter((s) => s.id !== targetId)
    if (existing) {
      if (existing.source === 'plugin') throw new PreviewError('operation_restricted')
      const entry: MarketServer = isUpdate
        ? {
            ...structuredClone(existing),
            title: server.title,
            version: server.version || null,
            spec: structuredClone(server.spec),
          }
        : {
            ...structuredClone(existing),
            title: server.title,
            version: server.version || null,
            spec: structuredClone(server.spec),
            agents,
            on: true,
          }
      return { entry, replace: true }
    }

    const baseName = isCommunity || targetSource === 'manual' ? server.title || targetId : targetId
    const entry: MarketServer = {
      id: targetId,
      name: serverName(baseName, others),
      title: server.title,
      source: targetSource,
      version: server.version || null,
      spec: structuredClone(server.spec),
      agents,
      on: true,
    }
    return { entry, replace: false }
  }

  private async commitStagedBundle(
    rowId: number,
    staged: StagedBundlePlan,
    agents: 'all' | AgentId[],
    rawValues: unknown,
  ): Promise<WireServerDetail> {
    const { args, env } = validateBundleValues(staged.plan, rawValues, staged.keptEnvKeys)
    let committed: CatalogServer
    try {
      committed = await this.ctx.port.request('market.bundleCommit', {
        token: staged.token,
        values: args,
      })
    } catch (error) {
      await this.ctx.port.request('market.bundleCancel', { token: staged.token }).catch(() => {})
      throw error instanceof PreviewError
        ? error
        : new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    const kept = await this.loadKeptServers(true)
    const { entry, replace } = this.resolveBundleServerEntry(committed, kept, agents, staged.update)
    await this.installServerEntry(entry, env, { replace })
    void this.ctx.port.request('market.checkMcp', { serverId: entry.id }).catch(() => {})
    return this.loadDetail(rowId, entry.id, false)
  }

  private async prepareCommunityBundle(
    rowId: number,
    listingId: string,
    isUpdate: boolean,
    autoCommitIfReady: boolean,
  ): Promise<WireBundlePrepareResult> {
    if (!(await this.isCloudEnabled())) throw new PreviewError('operation_restricted')
    const cachedPage = this.communityCache.get(listingId)
    if (cachedPage?.state === 'listed' && cachedPage.listing.kind !== 'mcp-server') {
      throw new PreviewError('operation_restricted')
    }
    const serverId = kettuId(listingId)
    const [plan, keysRes, agentsRes] = await Promise.all([
      this.ctx.port.request('market.bundlePrepare', { id: listingId }),
      isUpdate
        ? this.ctx.port.request('market.keys', undefined).catch(() => ({}) as MarketKeyState)
        : Promise.resolve({} as MarketKeyState),
      this.loadAgentMap(),
    ])
    const keptEnvKeys = new Set<string>(
      isUpdate && Array.isArray(keysRes[serverId]) ? keysRes[serverId]! : [],
    )
    const asksInput = (plan.inputs ?? []).some((input) =>
      input.env
        ? input.required && !keptEnvKeys.has(input.env)
        : input.required && !plan.previous?.[input.key]?.trim() && !input.default,
    )
    if (
      isUpdate &&
      autoCommitIfReady &&
      !plan.blocked &&
      typeof plan.token === 'string' &&
      plan.token &&
      !asksInput
    ) {
      const staged: StagedBundlePlan = {
        handle: '',
        token: plan.token,
        source: 'community',
        listingId,
        update: true,
        plan,
        keptEnvKeys,
        createdAt: Date.now(),
        timer: null,
      }
      const detail = await this.commitStagedBundle(rowId, staged, 'all', plan.previous ?? {})
      return { action: 'servers.bundlePrepare', autoCommitted: true, detail }
    }

    const handle = this.stageBundlePlan(plan, 'community', listingId, isUpdate, keptEnvKeys)
    return {
      action: 'servers.bundlePrepare',
      autoCommitted: false,
      plan: this.projectBundlePlan(
        plan,
        handle,
        'community',
        listingId,
        isUpdate,
        keptEnvKeys,
        agentsRes.list.map((a) => ({ id: a.id, name: a.name })),
      ),
    }
  }

  private async prepareLocalBundle(filePath: string): Promise<WireBundlePrepareResult> {
    const [plan, agentsRes] = await Promise.all([
      this.ctx.port.request('market.bundlePrepareLocal', { path: filePath }),
      this.loadAgentMap(),
    ])
    const keptEnvKeys = new Set<string>()
    const handle = this.stageBundlePlan(plan, 'local', null, false, keptEnvKeys)
    return {
      action: 'servers.bundlePrepare',
      autoCommitted: false,
      plan: this.projectBundlePlan(
        plan,
        handle,
        'local',
        null,
        false,
        keptEnvKeys,
        agentsRes.list.map((a) => ({ id: a.id, name: a.name })),
      ),
    }
  }

  private async commitBundle(
    rowId: number,
    handle: string,
    agents: 'all' | AgentId[],
    rawValues: unknown,
  ): Promise<WireServerDetail> {
    const staged = this.stagedBundles.get(handle)
    if (!staged) throw new PreviewError('not_found')
    this.stagedBundles.delete(handle)
    if (staged.timer !== null) clearTimeout(staged.timer)
    if (Date.now() - staged.createdAt >= BUNDLE_TTL_MS) {
      await this.ctx.port.request('market.bundleCancel', { token: staged.token }).catch(() => {})
      throw new PreviewError('not_found')
    }
    return this.commitStagedBundle(rowId, staged, agents, rawValues)
  }

  private async checkUpdate(serverId: string): Promise<{
    action: 'servers.checkUpdate'
    serverId: string
    currentVersion: string | null
    latestVersion: string | null
    hasUpdate: boolean
  }> {
    const installed = (await this.loadKeptServers(true)).find((s) => s.id === serverId)
    if (!installed) throw new PreviewError('not_found')
    if (installed.source === 'plugin' || installed.source === 'manual') {
      return {
        action: 'servers.checkUpdate',
        serverId,
        currentVersion: installed.version,
        latestVersion: installed.version,
        hasUpdate: false,
      }
    }
    let latestVersion: string | null = null
    if (installed.source === 'kettu') {
      const listingId = listingIdOf(installed.id)
      if (listingId) {
        const page = await this.fetchCommunityPage(listingId, true)
        if (page?.state === 'listed' && page.listing.kind === 'mcp-server') {
          latestVersion = page.server?.version || page.listing.version || null
        }
      }
    } else {
      const cat = await this.findCatalogServer(installed.id, true)
      latestVersion = cat?.version || null
    }
    return {
      action: 'servers.checkUpdate',
      serverId,
      currentVersion: installed.version,
      latestVersion,
      hasUpdate: isNewerVersion(latestVersion, installed.version),
    }
  }

  private async updateEndpoint(serverId: string, data: Record<string, unknown>): Promise<void> {
    if (data.detectSignIn !== undefined && typeof data.detectSignIn !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const shouldDetect = data.detectSignIn === true
    let probeTarget: { url: string; headers: { name: string; value: string }[] } | null = null
    await this.mutateServer(serverId, (server) => {
      if (server.source === 'plugin') throw new PreviewError('operation_restricted')
      if (server.spec.type === 'stdio') {
        if (
          typeof data.commandLine !== 'string' ||
          data.commandLine.length === 0 ||
          data.commandLine.length > MAX_COMMAND_LINE_CHARS ||
          /[\0\r\n]/.test(data.commandLine)
        ) {
          throw new PreviewError('invalid_request')
        }
        const words = splitCommand(data.commandLine)
        if (!words || words.length === 0 || !words[0]) {
          throw new PreviewError('invalid_request')
        }
        return {
          ...server,
          spec: {
            ...server.spec,
            command: words[0],
            args: words.slice(1),
          },
        }
      }
      if (server.source !== 'manual') {
        throw new PreviewError('operation_restricted')
      }
      if (
        typeof data.url !== 'string' ||
        data.url.length === 0 ||
        data.url.length > MAX_URL_CHARS
      ) {
        throw new PreviewError('invalid_request')
      }
      const trimmedUrl = data.url.trim()
      const parsed = URL.parse(trimmedUrl)
      if (!parsed || (parsed.protocol !== 'https:' && parsed.protocol !== 'http:')) {
        throw new PreviewError('invalid_request')
      }
      const staticHeaders: { name: string; value: string }[] = []
      if (data.headers !== undefined) {
        if (!Array.isArray(data.headers) || data.headers.length > MAX_HEADERS) {
          throw new PreviewError('invalid_request')
        }
        for (const h of data.headers) {
          if (
            !isRecord(h) ||
            typeof h.name !== 'string' ||
            typeof h.value !== 'string' ||
            h.value.length > MAX_HEADER_VALUE_CHARS ||
            /[\0\r\n]/.test(h.value)
          ) {
            throw new PreviewError('invalid_request')
          }
          const name = h.name.trim()
          if (!name) continue
          if (!HEADER_NAME_RE.test(name)) throw new PreviewError('invalid_request')
          staticHeaders.push({ name, value: h.value })
        }
      }
      const inputHeaders: McpValue[] = server.spec.headers.filter((h) => 'input' in h)
      const urlChanged = trimmedUrl !== server.spec.url
      if (shouldDetect || (urlChanged && !server.spec.oauth)) {
        probeTarget = { url: trimmedUrl, headers: staticHeaders }
      }
      return {
        ...server,
        spec: {
          ...server.spec,
          url: trimmedUrl,
          headers: [...inputHeaders, ...staticHeaders],
        },
      }
    })
    if (probeTarget) {
      const target: { url: string; headers: { name: string; value: string }[] } = probeTarget
      const found = await this.probeSignIn(target.url, target.headers)
      if (found) {
        await this.mutateServer(serverId, (cur) =>
          cur.spec.type === 'http' ? { ...cur, spec: { ...cur.spec, oauth: found } } : cur,
        ).catch(() => {})
      }
    }
  }

  private async acceptTools(
    serverId: string,
    handle: string,
    names: readonly string[],
  ): Promise<void> {
    const staged = this.stagedReviews.get(handle)
    if (!staged) throw new PreviewError('not_found')
    this.stagedReviews.delete(handle)
    if (Date.now() - staged.createdAt >= REVIEW_TTL_MS) throw new PreviewError('not_found')
    if (staged.serverId !== serverId) throw new PreviewError('conflict')

    const deduped: string[] = []
    const seen = new Set<string>()
    for (const rawName of names) {
      const exact = strictToolName(rawName)
      if (!exact || !staged.pendingNames.has(exact)) throw new PreviewError('invalid_request')
      if (!seen.has(exact)) {
        seen.add(exact)
        deduped.push(exact)
      }
    }
    if (deduped.length === 0) throw new PreviewError('invalid_request')

    const liveDiffs = await this.ctx.port.request('market.mcpToolDiff', { serverId })
    if (!Array.isArray(liveDiffs) || liveDiffs.length === 0) throw new PreviewError('conflict')
    if (toolDiffDigest(liveDiffs) !== staged.digest) throw new PreviewError('conflict')

    try {
      await this.ctx.port.request('market.acceptMcpTools', {
        serverId,
        names: deduped,
        expectedDiffDigest: staged.digest,
      })
    } catch (error) {
      if (isRecord(error) && error.code === 'conflict') throw new PreviewError('conflict')
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async reconnectServer(rowId: number, serverId: string): Promise<void> {
    const sessionId = this.resolveActiveSessionId(rowId)
    if (sessionId) {
      try {
        const list = await this.ctx.port.request('sessions.mcpServers', { sessionId })
        const handed = Array.isArray(list) ? list.find((s) => s.serverId === serverId) : null
        if (handed?.routed) {
          await this.ctx.port.request('sessions.mcpServer', {
            sessionId,
            serverId,
            action: 'reconnect',
          })
          return
        }
      } catch {
        // Fall through to stopping running instances + checking server directly.
      }
    }
    try {
      const instances = await this.ctx.port.request('market.mcpInstances', { serverId })
      if (Array.isArray(instances)) {
        for (const inst of instances) {
          if (inst.running) {
            await this.ctx.port
              .request('market.mcpStop', { serverId, instance: inst.id })
              .catch(() => {})
          }
        }
      }
    } catch {
      // Ignore stop errors and still trigger checkMcp.
    }
    await this.ctx.port.request('market.checkMcp', { serverId })
  }

  private async stopInstance(serverId: string, instanceHandle: string): Promise<void> {
    const staged = this.instanceHandles.get(instanceHandle)
    if (!staged || staged.serverId !== serverId) throw new PreviewError('not_found')
    await this.ctx.port.request('market.mcpStop', {
      serverId,
      instance: staged.instanceId,
    })
    this.instanceHandles.delete(instanceHandle)
  }

  private clearOAuthMemory(serverId: string, clearOutcome: boolean): ActiveServerOAuth | null {
    const active = this.activeOAuth.get(serverId) ?? null
    if (active) {
      if (active.timer !== null) clearTimeout(active.timer)
      active.userCode = null
      this.activeOAuth.delete(serverId)
    }
    if (clearOutcome) this.oauthOutcomes.delete(serverId)
    return active
  }

  private trackCancelledLogin(loginId: string): void {
    if (this.cancelledLogins.size >= MAX_STAGED) {
      const oldest = this.cancelledLogins.values().next().value
      if (oldest) this.cancelledLogins.delete(oldest)
    }
    this.cancelledLogins.add(loginId)
  }

  private async dropFreshServer(serverId: string): Promise<void> {
    try {
      await this.uninstallServer(serverId)
    } catch {
      // Ignore if already removed or missing.
    }
  }

  private expireActiveOAuth(serverId: string): void {
    const active = this.clearOAuthMemory(serverId, false)
    if (!active) return
    this.trackCancelledLogin(active.loginId)
    void this.ctx.port.request('market.cancelConnect', { loginId: active.loginId }).catch(() => {})
    const removedFresh = active.fresh
    if (removedFresh) {
      void this.dropFreshServer(serverId)
    }
    const expired: WireServerOAuthState = {
      phase: 'expired',
      kind: active.kind,
      openedOnHost: false,
      userCode: null,
      verificationLocation: null,
      expiresAt: null,
      errorCode: 'oauth_expired',
    }
    this.oauthOutcomes.set(serverId, expired)
    if (!this.closing) {
      this.ctx.emit(0, {
        event: 'servers.oauth',
        serverId,
        connectionState: null,
        oauth: expired,
        removedFresh,
      })
    }
  }

  private scheduleOAuthExpiry(
    serverId: string,
    loginId: string,
    delayMs: number,
  ): ReturnType<typeof setTimeout> {
    const timer = setTimeout(
      () => {
        const cur = this.activeOAuth.get(serverId)
        if (!cur || cur.loginId !== loginId) return
        this.expireActiveOAuth(serverId)
      },
      Math.max(1, delayMs),
    )
    timer.unref?.()
    return timer
  }

  private oauthStateFor(serverId: string): WireServerOAuthState | null {
    const active = this.activeOAuth.get(serverId)
    if (active) {
      if (Date.now() >= active.expiresAt) {
        this.expireActiveOAuth(serverId)
        return this.oauthOutcomes.get(serverId) ?? null
      }
      return {
        phase: active.phase,
        kind: active.kind,
        openedOnHost: active.kind === 'browser' ? active.openedOnHost : false,
        userCode: active.kind === 'device' ? active.userCode : null,
        verificationLocation: active.kind === 'device' ? active.verificationLocation : null,
        expiresAt: active.expiresAt,
        errorCode: active.errorCode,
      }
    }
    return this.oauthOutcomes.get(serverId) ?? null
  }

  private async connectOAuth(serverId: string, options?: { fresh?: boolean }): Promise<void> {
    const fresh = options?.fresh === true
    const prev = this.clearOAuthMemory(serverId, true)
    if (prev) this.trackCancelledLogin(prev.loginId)

    let start: ConnectStart
    try {
      start = await this.ctx.port.request('market.connect', { serverId, openOnHost: true })
    } catch (error) {
      if (fresh) await this.dropFreshServer(serverId)
      const failed: WireServerOAuthState = {
        phase: 'failed',
        kind: null,
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt: null,
        errorCode: classifyOAuthError(
          isRecord(error) && typeof error.message === 'string' ? error.message : undefined,
        ),
      }
      this.oauthOutcomes.set(serverId, failed)
      return
    }

    const now = Date.now()
    const loginId = isRecord(start) ? safeLoginId(start.loginId) : null
    if (!loginId) {
      if (fresh) await this.dropFreshServer(serverId)
      this.oauthOutcomes.set(serverId, {
        phase: 'failed',
        kind: null,
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt: null,
        errorCode: 'oauth_invalid_response',
      })
      return
    }
    if (start.kind === 'browser') {
      const expiresAt = now + BROWSER_OAUTH_TTL_MS
      const openedOnHost = start.openedOnHost === true
      this.activeOAuth.set(serverId, {
        loginId,
        serverId,
        fresh,
        phase: 'waiting',
        kind: 'browser',
        openedOnHost,
        userCode: null,
        verificationLocation: null,
        expiresAt,
        errorCode: openedOnHost ? null : 'browser_unavailable',
        timer: this.scheduleOAuthExpiry(serverId, loginId, BROWSER_OAUTH_TTL_MS),
      })
    } else if (start.kind === 'device') {
      const userCode =
        typeof start.userCode === 'string' && DEVICE_USER_CODE_RE.test(start.userCode)
          ? start.userCode
          : null
      const verificationLocation = sanitizeDeviceVerificationLocation(start.verificationUri)
      const rawExpiresAt =
        typeof start.expiresAt === 'number' && Number.isFinite(start.expiresAt)
          ? Math.floor(start.expiresAt)
          : null
      const expiresAt =
        rawExpiresAt !== null && rawExpiresAt > now
          ? Math.min(rawExpiresAt, now + MAX_DEVICE_OAUTH_TTL_MS)
          : null
      if (!userCode || !verificationLocation || expiresAt === null) {
        this.trackCancelledLogin(loginId)
        void this.ctx.port.request('market.cancelConnect', { loginId }).catch(() => {})
        if (fresh) await this.dropFreshServer(serverId)
        this.oauthOutcomes.set(serverId, {
          phase: 'failed',
          kind: 'device',
          openedOnHost: false,
          userCode: null,
          verificationLocation: null,
          expiresAt: null,
          errorCode: 'oauth_invalid_response',
        })
      } else {
        this.activeOAuth.set(serverId, {
          loginId,
          serverId,
          fresh,
          phase: 'waiting',
          kind: 'device',
          openedOnHost: false,
          userCode,
          verificationLocation,
          expiresAt,
          errorCode: null,
          timer: this.scheduleOAuthExpiry(serverId, loginId, expiresAt - now),
        })
      }
    } else if (start.kind === 'open') {
      const expiresAt = now + OPEN_OAUTH_TTL_MS
      this.activeOAuth.set(serverId, {
        loginId,
        serverId,
        fresh,
        phase: 'starting',
        kind: 'open',
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt,
        errorCode: null,
        timer: this.scheduleOAuthExpiry(serverId, loginId, OPEN_OAUTH_TTL_MS),
      })
    }
  }

  private async reopenOAuth(serverId: string): Promise<{
    action: 'servers.oauthReopen'
    serverId: string
    opened: boolean
    oauth: WireServerOAuthState | null
  }> {
    const active = this.activeOAuth.get(serverId)
    if (!active || active.kind !== 'browser') throw new PreviewError('not_found')
    if (Date.now() >= active.expiresAt) {
      this.expireActiveOAuth(serverId)
      return {
        action: 'servers.oauthReopen',
        serverId,
        opened: false,
        oauth: this.oauthStateFor(serverId),
      }
    }
    const res = await this.ctx.port.request('market.openConnect', { loginId: active.loginId })
    const opened = Boolean(isRecord(res) && res.opened === true)
    active.openedOnHost = opened
    active.errorCode = opened ? null : 'browser_unavailable'
    return {
      action: 'servers.oauthReopen',
      serverId,
      opened,
      oauth: this.oauthStateFor(serverId),
    }
  }

  private async cancelOAuth(serverId: string): Promise<void> {
    const active = this.clearOAuthMemory(serverId, true)
    if (active) {
      this.trackCancelledLogin(active.loginId)
      await this.ctx.port
        .request('market.cancelConnect', { loginId: active.loginId })
        .catch(() => {})
      if (active.fresh) {
        await this.dropFreshServer(serverId)
      }
    }
  }

  private async disconnectOAuth(serverId: string): Promise<void> {
    const active = this.clearOAuthMemory(serverId, true)
    if (active) {
      this.trackCancelledLogin(active.loginId)
      await this.ctx.port
        .request('market.cancelConnect', { loginId: active.loginId })
        .catch(() => {})
    }
    await this.ctx.port.request('market.disconnect', { serverId })
  }

  private async loadCalls(
    serverId: string,
    failed: boolean,
    range: 'hour' | 'day' | 'week' | 'month',
    query: string,
    limit: number,
  ): Promise<{
    action: 'servers.calls'
    serverId: string
    failed: boolean
    range: 'hour' | 'day' | 'week' | 'month'
    query: string
    calls: WireServerCall[]
  }> {
    const res = await this.ctx.port.request('market.mcpCalls', {
      serverId,
      failed,
      since: Date.now() - CALL_RANGES[range],
      ...(query ? { query } : {}),
      limit,
    })
    const calls: WireServerCall[] = (Array.isArray(res?.calls) ? res.calls : [])
      .slice(0, MAX_CALLS)
      .map((call: McpCallRecord) => ({
        at: nonNegInt(call.at),
        tool: sanitizeText(call.tool, 128),
        agentId: call.agentId && isAgentId(call.agentId) ? call.agentId : null,
        inSession: Boolean(call.sessionId),
        app:
          call.app && Object.hasOwn(MCP_TERMINAL_APPS, call.app)
            ? MCP_TERMINAL_APPS[call.app]
            : null,
        folderLabel: call.folder ? safeFolderLabel(call.folder) : null,
        ms: nonNegInt(call.ms),
        bytes: nonNegInt(call.bytes),
        result:
          call.result === 'ok' ||
          call.result === 'tool-error' ||
          call.result === 'error' ||
          call.result === 'refused' ||
          call.result === 'cancelled'
            ? call.result
            : 'error',
        error: call.error ? sanitizeText(call.error, 300) : null,
      }))
    return { action: 'servers.calls', serverId, failed, range, query, calls }
  }

  private async loadLogs(
    rowId: number,
    serverId: string,
  ): Promise<{
    action: 'servers.logs'
    serverId: string
    logs: WireServerLog[]
    instances: WireServerInstance[]
  }> {
    const activeSessionId = this.resolveActiveSessionId(rowId)
    const [logsRes, instancesRes] = await Promise.all([
      this.ctx.port.request('market.mcpLogs', { serverId }),
      this.ctx.port
        .request('market.mcpInstances', { serverId })
        .catch(() => [] as McpInstanceInfo[]),
    ])
    const rawInstances = Array.isArray(instancesRes) ? instancesRes : []
    const instances: WireServerInstance[] = rawInstances.map((inst) => ({
      handle: this.registerInstanceHandle(serverId, inst.id),
      sharing:
        inst.sharing === 'session' ||
        inst.sharing === 'folder' ||
        inst.sharing === 'all' ||
        inst.sharing === 'link'
          ? inst.sharing
          : 'session',
      running: inst.running === true,
      forCurrentSession: Boolean(activeSessionId && inst.sessionId === activeSessionId),
      folderLabel: safeFolderLabel(inst.folder),
      startedAt: safeTimestamp(inst.startedAt),
      lastCallAt: safeTimestamp(inst.lastCallAt),
      stopsAt: safeTimestamp(inst.stopsAt),
    }))
    const logs: WireServerLog[] = (Array.isArray(logsRes) ? logsRes : []).map(
      (entry: McpServerLog) => {
        const formatted = sanitizeMultiline(entry.text, MAX_LOG_CHARS)
        return {
          instanceHandle: entry.instance
            ? this.registerInstanceHandle(serverId, entry.instance)
            : null,
          folderLabel: safeFolderLabel(entry.folder),
          running: entry.running === true,
          text: formatted.text,
          truncated: formatted.truncated,
        }
      },
    )
    return { action: 'servers.logs', serverId, logs, instances }
  }

  private async loadTerminalRows(): Promise<WireTerminalRow[]> {
    const [rows, agentsRes] = await Promise.all([
      this.ctx.port.request('market.mcpTerminal', undefined),
      this.loadAgentMap(),
    ])
    return (Array.isArray(rows) ? rows : []).map((row: McpTerminalRow) => ({
      target: row.target,
      label: terminalTargetLabel(row.target, agentsRes.map),
      isApp: terminalApp(row.target) !== null,
      fileLabel: safeFolderLabel(row.file) || sanitizeText(row.file, 80),
      on: row.on === true,
      unsupported:
        row.unsupported === 'format' || row.unsupported === 'no-bridge' ? row.unsupported : null,
      own: nonNegInt(row.own),
      backedUpAt: safeTimestamp(row.backedUpAt),
      changed: nonNegInt(row.changed),
      error: typeof row.error === 'string' ? sanitizeText(row.error, 60) : null,
      sharedLabels: Array.isArray(row.shared)
        ? row.shared
            .filter((app) => Object.hasOwn(MCP_TERMINAL_APPS, app))
            .map((app) => MCP_TERMINAL_APPS[app])
        : [],
    }))
  }

  private async planTerminalOn(target: McpTerminalTarget): Promise<WireTerminalPlan> {
    const plan: McpTerminalPlan = await this.ctx.port.request('market.mcpTerminalPlan', { target })
    if (this.terminalPlans.size >= MAX_STAGED) {
      const oldest = this.terminalPlans.keys().next().value
      if (oldest) this.terminalPlans.delete(oldest)
    }
    const planHandle = `srvterm_${randomBytes(16).toString('hex')}`
    this.terminalPlans.set(planHandle, {
      handle: planHandle,
      target,
      planId: plan.id,
      createdAt: Date.now(),
    })
    return {
      action: 'servers.terminalPlan',
      target,
      planHandle,
      files: (plan.files ?? []).map((f) => {
        const before = sanitizeMultiline(f.before, MAX_TERMINAL_DIFF_CHARS)
        const after = sanitizeMultiline(f.after, MAX_TERMINAL_DIFF_CHARS)
        return {
          fileLabel: safeFolderLabel(f.path),
          keys: Array.isArray(f.keys) ? f.keys.map((k) => sanitizeText(k, 80)) : [],
          kind: f.kind === 'tools' ? 'tools' : 'servers',
          tools: nonNegInt(f.tools),
          before: before.text,
          after: after.text,
          truncated: before.truncated || after.truncated,
        }
      }),
      imports: (plan.imports ?? []).map((i) => ({
        name: sanitizeText(i.name, 80),
        command: sanitizeText(i.command, 200),
        keys: i.keys === true,
      })),
      entries: (plan.entries ?? []).map((e) => ({
        name: sanitizeText(e.name, 80),
        replaces: e.replaces === true,
      })),
    }
  }

  private async applyTerminalOn(target: McpTerminalTarget, planHandle: string): Promise<void> {
    const staged = this.terminalPlans.get(planHandle)
    if (!staged) throw new PreviewError('not_found')
    this.terminalPlans.delete(planHandle)
    if (Date.now() - staged.createdAt >= PLAN_TTL_MS) throw new PreviewError('not_found')
    if (staged.target !== target) throw new PreviewError('conflict')
    await this.ctx.port.request('market.mcpTerminalOn', { target, planId: staged.planId })
  }

  private async planTerminalOff(target: McpTerminalTarget): Promise<WireTerminalOffPlan> {
    const plan: McpTerminalOffPlan = await this.ctx.port.request('market.mcpTerminalOffPlan', {
      target,
    })
    return {
      action: 'servers.terminalOffPlan',
      target,
      back: (plan.back ?? []).map((i) => ({
        name: sanitizeText(i.name, 80),
        command: sanitizeText(i.command, 200),
        keys: i.keys === true,
      })),
      removed: (plan.removed ?? []).map((n) => sanitizeText(n, 80)),
      tools: nonNegInt(plan.tools),
    }
  }

  private async loadTerminalDrift(target: McpTerminalTarget): Promise<{
    action: 'servers.terminalDrift'
    target: McpTerminalTarget
    drifts: WireTerminalDrift[]
  }> {
    const drifts: McpTerminalDrift[] = await this.ctx.port.request('market.mcpTerminalDrift', {
      target,
    })
    return {
      action: 'servers.terminalDrift',
      target,
      drifts: (Array.isArray(drifts) ? drifts : []).map((d) => ({
        name: sanitizeText(d.name, 80),
        kind: d.kind === 'removed' ? 'removed' : 'changed',
        command: d.command ? sanitizeText(d.command, 200) : null,
        keys: d.keys === true,
      })),
    }
  }

  private async loadTerminalBackups(target: McpTerminalTarget): Promise<{
    action: 'servers.terminalBackups'
    target: McpTerminalTarget
    backups: WireTerminalBackup[]
  }> {
    const backups: McpTerminalBackup[] = await this.ctx.port.request('market.mcpTerminalBackups', {
      target,
    })
    return {
      action: 'servers.terminalBackups',
      target,
      backups: (Array.isArray(backups) ? backups : []).map((b) => ({
        id: b.id,
        at: nonNegInt(b.at),
        reason: b.reason,
        servers: nonNegInt(b.servers),
        first: b.first === true,
      })),
    }
  }
}
