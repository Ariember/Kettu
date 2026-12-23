// Credential-free projection of agent statuses, options and idle-release state
// for GPUI Settings > Agents.
import { createHash } from 'node:crypto'
import { homedir } from 'node:os'
import { basename, relative } from 'node:path'
import {
  MAX_PINNED_MODELS,
  type AgentDetails,
  type AgentOptions,
  type AgentProvider,
  type AgentStatus,
  type AutoCompactSettings,
  type ClaudeSettings,
  type CodebuddySettings,
  type EnvironmentInfo,
  type ImportableSession,
  type InstallOffer,
  type InstallRoute,
  type PlanLimit,
  type PlanResets,
  type ProviderBalance,
} from '@shared/agent-host'
import {
  harnessOf,
  isAgentId,
  isDefaultAgent,
  MULTI_AGENT_HARNESSES,
  signsInWithKeyOnly,
  sortAgentIds,
  takesClaudeSettings,
  takesCodebuddySettings,
  takesOptionalPermissionModes,
  takesStartMode,
  type AgentId,
  type HarnessId,
} from '@shared/agents'
import { compactSteps, takesAutoCompact, type CompactUnit } from '@shared/auto-compact'
import { decodeProviderModelChoice, supportsModelProviders } from '@shared/agent-providers'
import {
  resolveHarnessCapabilities,
  summarizeHarnessCapabilities,
  type CapabilityGapReason,
  type CapabilityNoteKey,
  type CapabilitySupport,
  type HarnessCapabilityId,
} from '@shared/harness-capabilities'
import { workflowAgents } from '../../../src/agent-host/workflow/host-agents'
import { awaitsPackage, hasProgram, isHarnessInstalled } from '@shared/harness-install-state'
import type { IdleReleaseState } from '@shared/idle-release'
import { redactLogText } from '@shared/log/process-log'
import { limitLevel, summarizeAgentPlanLimits, type LimitLevel } from '@shared/plan-limits'
import { portErrorCode } from '@shared/port-rpc'
import {
  isAgentAffectedByProxyOutage,
  sanitizeProxyDisplayUrl,
  type ProxyHealthStatus,
  type ProxyTestResult,
} from '@shared/proxy-health'
import { agentColor, piPermissionModesEnabled, type SettingsFile } from '@shared/settings'
import { orderSignInMethods, resolveSignInRecovery } from '@shared/sign-in-recovery'
import { selectChoices } from './live-agents'
import { providerTerminalKey, signInMethods, type WireSignIn } from './live-agent-signin'
import { googleSignIn, type WireGoogleSignIn } from './live-agent-google'
import { publicProxy } from './live-network-preferences'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export interface WireSettingsChoice {
  id: string
  name: string
  fullAccess?: boolean
}

export interface WireSettingsLimit {
  window: string
  label: string
  usedPercent: number | null
  level: LimitLevel
  resetsAt: number | null
  observedAt: number
}

export interface WireSettingsAgent {
  id: AgentId
  name: string
  harnessId: HarnessId
  harnessName: string
  isDefault: boolean
  disabled: boolean
  color: string | null
  state: 'ready' | 'available' | 'sign_in' | 'missing' | 'failed' | 'unchecked'
  detail: string | null
  version: string | null
  accountKind: string
  accountEmail: string | null
  accountLabel: string | null
  accountTier: string | null
  reportsLimits: boolean
  limitsReason: string | null
  limitsError: string | null
  observedAt: number | null
  primaryLimit: WireSettingsLimit | null
  limits: WireSettingsLimit[]
  exhaustedSecondary: string[]
  apiKeySet: boolean | null
  canLogout: boolean
  signedIn: boolean
  credentialExpired: boolean
  canClearCredentials: boolean
  signInMethods: WireSignIn[]
  googleSignIn: WireGoogleSignIn | null
  proxy: ReturnType<typeof publicProxy>
  proxyAffected: boolean
  sharesSignIn: boolean
  isolationMode: 'file' | 'keychain' | null
  isolationSharedConfig: boolean | null
  takesStartMode: boolean
  takesOptionalPermissionModes: boolean
  startMode: string | null
  modes: WireSettingsChoice[]
  models: WireSettingsChoice[]
  roleEfforts: Record<string, WireSettingsChoice[]>
  pinnedModels: string[]
  takesAutoCompact: boolean
  takesClaudeSettings: boolean
  takesCodebuddySettings: boolean
  canListSessions: boolean
  resetsCount: number
  updateAvailable: boolean
  updateVersion: string | null
  updateSkipped: boolean
  updateCheckedAt: number | null
  cliCommand: string | null
  cliFound: boolean | null
  cliVersion: string | null
  cliProblem: 'unsupported' | 'failed' | 'too-old' | null
  cliMinimumVersion: string | null
  cliCheckable: boolean
  canInstall: boolean
  canUpdate: boolean
  managedUpdateVersion: string | null
  updateDowngrade: boolean
  taskKind: 'install' | 'update' | null
  taskState: 'running' | 'failed' | null
  taskMethod: string | null
  taskHasError: boolean
  canBeLightTask: boolean
}

export const SAFE_INSTALL_ROUTES = ['copy', 'archive', 'npm', 'brew', 'winget'] as const
export type SafeInstallRouteId = (typeof SAFE_INSTALL_ROUTES)[number]

export function isSafeInstallRouteId(value: unknown): value is SafeInstallRouteId {
  return typeof value === 'string' && (SAFE_INSTALL_ROUTES as readonly string[]).includes(value)
}

export interface WireInstallNeed {
  kind: 'node' | 'npm' | 'uv'
  minimum: string | null
  found: string | null
  ok: boolean
}

export interface WireInstallRoute {
  id: SafeInstallRouteId
  managedByKettu: boolean
  available: boolean
  firstStart: boolean
  installable: boolean
  targetKind: 'npm' | 'uvx' | 'archive' | 'command'
  targetName: string | null
  version: string | null
  sourceKind: 'npm' | 'registry' | 'vendor' | 'brew' | 'winget' | 'pypi'
  sizeBytes: number | null
  sizePackageOnly: boolean
  needs: WireInstallNeed[]
  fingerprint: string
}

export interface WireInstallOffer {
  agentId: AgentId
  agentName: string
  harnessName: string
  eligible: boolean
  busy: boolean
  routes: WireInstallRoute[]
}

export interface WireUpdatePlan {
  agentId: AgentId
  agentName: string
  harnessName: string
  eligible: boolean
  busy: boolean
  currentVersion: string | null
  targetVersion: string | null
  adapterVersion: string | null
  packageName: string | null
  isSdk: boolean
  sourceKind: 'registry' | 'kettu' | 'npm'
  downgrade: boolean
  skipped: boolean
  fingerprint: string | null
}

export interface WireEnvironmentInfo {
  source: 'pending' | 'login-shell' | 'inherited' | 'fallback'
  resolvedAt: number | null
  nodeVersion: string | null
  npmAvailable: boolean
  warning: string | null
}

export interface WireAutoCompactRow {
  model: string
  name: string | null
  value: number | null
  other: string | null
}

export interface WireAutoCompactState {
  agentId: AgentId
  status: 'ready' | 'unsupported'
  unit?: CompactUnit
  min?: number
  max?: number
  steps?: number[]
  all?: number | null
  allOther?: string | null
  models?: WireAutoCompactRow[] | null
}

export interface WireAddableHarness {
  harnessId: HarnessId
  harnessName: string
  version: string | null
  canUseDefault: boolean
  multiAgent: boolean
  isolationMinimum: string | null
  takesKey: boolean
  providers: boolean
  nativeSources: boolean
  command: string | null
}

export interface WireIdleReleaseRule {
  now: boolean
  outOfView: number
  inView: number
  limit: number | null
}

export interface WireIdleReleaseState {
  memory: 'plenty' | 'tight' | 'critical' | 'unknown'
  rule: WireIdleReleaseRule | null
  fallback: string[]
}

// Catalog rows are independent of the accounts attached to a harness. In
// particular, never expose credentials, paths, command lines or account data
// from an unregistered default agent just to render its installation status.
export interface WireHarness {
  id: HarnessId
  name: string
  state: WireSettingsAgent['state']
  installed: boolean
  version: string | null
  packageName: string | null
  packageInstalled: boolean
  sdk: boolean
  command: string | null
  onPath: boolean
  customProgram: boolean
  canChooseProgram: boolean
  kettuCopy: boolean
  programMethod: string | null
  hasUnusedProgram: boolean
  missingCustomProgram: boolean
  hasFoundProgram: boolean
  canRemoveProgram: boolean
  managed: boolean
  autoUpdate: boolean | null
  canInstall: boolean
  canUpdate: boolean
  canUpdateCli: boolean
  updateVersion: string | null
  checked: boolean
  taskState: 'failed' | 'running' | null
  taskHasError: boolean
  updating: boolean
  warning: 'unsupported' | 'broken' | null
}

export interface WireProxyHealth {
  state: 'ok' | 'unreachable'
  proxyUrl: string | null
  source: 'custom' | 'agent-custom' | 'env' | 'system' | null
  scope: 'global' | 'agent' | null
  affectedAgents: AgentId[]
  errorCode: string | null
  checkedAt: number
}

export interface WireProxyTestResult {
  status: 'reachable' | 'unreachable' | 'direct' | 'invalid'
  proxyUrl: string | null
  source: 'custom' | 'agent-custom' | 'env' | 'system' | 'direct' | null
  latencyMs: number | null
  errorCode: string | null
  issue: 'invalid' | 'socks-credentials' | null
}

export interface WirePlanResetCredit {
  id: string
  until: number | null
}

export interface WirePlanResets {
  count: number
  each: WirePlanResetCredit[] | null
  observedAt: number
}

export interface WireProviderBalance {
  label: string
  amount: number
  currency: string
  expiresAt: number | null
}

export interface WireAgentBalance {
  state: 'ready' | 'unsupported' | 'error'
  balances: WireProviderBalance[]
  observedAt: number
  error: string | null
}

export interface WireAgentProviderAccount {
  id: string | null
  label: string
  method: 'key' | 'oauth' | 'external' | 'env'
  needsAuth: boolean
  active: boolean
}

export interface WireAgentProvider {
  id: string
  name: string
  methods: { type: 'key' | 'oauth' | 'command' | 'external' | 'env'; label: string }[]
  accounts: WireAgentProviderAccount[]
  canSetKey: boolean
  loginKey: string | null
  usage: {
    state: 'ready' | 'unsupported' | 'error'
    limits: WireSettingsLimit[]
    balances: WireProviderBalance[]
    observedAt: number
    error: string | null
  } | null
}

export interface WireAgentModelProvider {
  id: string
  models: number
}

export interface WireHarnessCapability {
  id: HarnessCapabilityId
  status: CapabilitySupport
  gapReason: CapabilityGapReason | null
  note: CapabilityNoteKey | null
}

export interface WireHarnessCapabilitySummary {
  supported: number
  partial: number
  unavailable: number
  total: number
}

export interface WireAgentPanel {
  agentId: AgentId
  credentialExpired: boolean
  canClearCredentials: boolean
  sharesSignIn: boolean
  takesClaudeSettings: boolean
  takesCodebuddySettings: boolean
  canListSessions: boolean
  proxyAffected: boolean
  proxyHealth: WireProxyHealth | null
  providers: WireAgentProvider[] | null
  modelProviders: WireAgentModelProvider[] | null
  resets: WirePlanResets | null
  resetsError: string | null
  balance: WireAgentBalance | null
  signInMethods: WireSignIn[]
  capabilities: WireHarnessCapability[]
  capabilitiesSummary: WireHarnessCapabilitySummary
}

export interface WireClaudeSettingsState {
  agentId: AgentId
  status: 'ready' | 'unsupported'
  promptCacheTtl: '5m' | '1h' | null
  defaultWindow: number | null
  compact: { model: string; name: string | null; window: number | null }[]
}

export interface WireCodebuddySettingsState {
  agentId: AgentId
  status: 'ready' | 'unsupported'
  site: 'international' | 'china' | 'automatic' | 'other'
  otherSite: string | null
  shellOverrides: string[]
  keyOnly: boolean
}

export interface WireImportableSession {
  sessionId: string
  title: string
  updatedAt: string | null
  cwd: string | null
  messageCount: number | null
  imported: boolean
  held: boolean
  model: string | null
  firstPrompt: string | null
}

export interface WireAgentSessionsPage {
  agentId: AgentId
  sessions: WireImportableSession[]
  nextCursor: string | null
}

export interface WireDraftReport {
  draft: string | null
  agent: string | null
  fallbackFrom: string | null
}

export interface WireAgentsOverview {
  agents: WireSettingsAgent[]
  harnesses: WireHarness[]
  addable: WireAddableHarness[]
  idleRelease: WireIdleReleaseState | null
  environment: WireEnvironmentInfo | null
  proxyHealth: WireProxyHealth | null
  piPermissionModes: boolean
  maxPinnedModels: number
}

export interface WireAgentConfigPlace {
  id: string
  label: string
  exists: boolean
  envVar: string | null
}

export interface WireHarnessProgram {
  harnessId: HarnessId
  command: string | null
  onPath: boolean
  canChoose: boolean
  customProgram: boolean
  kettuCopy: boolean
  path: string | null
  overridePath: string | null
  movedTo: string | null
  foundPath: string | null
  missingPath: string | null
  version: string | null
  method: string | null
  envVariable: string | null
  problemKind: 'unsupported' | 'failed' | 'too-old' | null
  problemReason: string | null
  unusedCommand: string | null
  unusedVersion: string | null
  unusedWhyKind: 'range' | 'manifest' | 'other' | null
  unusedWhyDetail: string | null
}

function safeText(value: unknown, maxChars: number): string | null {
  if (typeof value !== 'string') return null
  const clean = redactLogText(value)
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]+/gu, ' ')
    .trim()
  if (!clean) return null
  return clean.length > maxChars ? clean.slice(0, maxChars).trimEnd() : clean
}

function versionOf(status: AgentStatus): string | null {
  return safeText(status.version ?? status.release?.version ?? status.package?.version ?? null, 48)
}

function stateOf(status: AgentStatus): WireSettingsAgent['state'] {
  if (status.state === 'failed') return 'failed'
  if (status.state === 'not-installed' || (status.package && !status.package.installed)) {
    return 'missing'
  }
  if (status.credentialExpired || status.signIn === 'required') return 'sign_in'
  if (status.state === 'ready') return 'ready'
  if (status.state === 'available') return 'available'
  return 'unchecked'
}

function toWireLimit(limit: PlanLimit): WireSettingsLimit {
  return {
    window: safeText(limit.window, 64) ?? limit.window,
    label: safeText(limit.label, 96) ?? limit.window,
    usedPercent:
      typeof limit.usedPercent === 'number' && Number.isFinite(limit.usedPercent)
        ? Math.max(0, Math.min(100, limit.usedPercent))
        : null,
    level: limitLevel(limit),
    resetsAt:
      typeof limit.resetsAt === 'number' && Number.isFinite(limit.resetsAt) ? limit.resetsAt : null,
    observedAt:
      typeof limit.observedAt === 'number' && Number.isFinite(limit.observedAt)
        ? limit.observedAt
        : 0,
  }
}

function safeChoices(
  agentId: AgentId,
  entry: AgentOptions | undefined,
  category: 'model' | 'mode' | 'thought_level',
): WireSettingsChoice[] {
  if (!entry) return []
  const opt = entry.config.find((item) => item.category === category && item.type === 'select')
  if (!opt) return []
  try {
    return selectChoices(agentId, opt)
  } catch {
    return []
  }
}

function compactPlace(rawPath: string): string {
  const home = homedir()
  const rel = relative(home, rawPath)
  if (rel && !rel.startsWith('..') && !/^[a-zA-Z]:/.test(rel)) {
    return `~/${rel.replace(/\\/g, '/')}`
  }
  return basename(rawPath) || rawPath
}

export function projectAgentDetails(details: AgentDetails): { config: WireAgentConfigPlace[] } {
  return {
    config: details.config.map((item) => ({
      id: item.id,
      label: safeText(compactPlace(item.path), 160) ?? item.id,
      exists: item.exists,
      envVar: safeText(item.env, 64),
    })),
  }
}

export function projectProxyHealth(
  raw: ProxyHealthStatus | null | undefined,
): WireProxyHealth | null {
  if (!raw || typeof raw !== 'object') return null
  const state = raw.state === 'unreachable' ? 'unreachable' : 'ok'
  const source =
    raw.source === 'custom' ||
    raw.source === 'agent-custom' ||
    raw.source === 'env' ||
    raw.source === 'system'
      ? raw.source
      : null
  const scope = raw.scope === 'global' || raw.scope === 'agent' ? raw.scope : null
  const affectedAgents = Array.isArray(raw.affectedAgents)
    ? raw.affectedAgents.filter((id): id is AgentId => isAgentId(id))
    : []
  return {
    state,
    proxyUrl: sanitizeProxyDisplayUrl(raw.proxyUrl),
    source,
    scope,
    affectedAgents,
    errorCode: safeText(raw.errorCode, 48),
    checkedAt:
      typeof raw.checkedAt === 'number' && Number.isFinite(raw.checkedAt) ? raw.checkedAt : 0,
  }
}

export function projectProxyTestResult(raw: ProxyTestResult): WireProxyTestResult {
  if (raw.status === 'reachable') {
    return {
      status: 'reachable',
      proxyUrl: sanitizeProxyDisplayUrl(raw.proxyUrl),
      source: raw.source,
      latencyMs:
        typeof raw.latencyMs === 'number' && Number.isFinite(raw.latencyMs)
          ? Math.max(0, Math.round(raw.latencyMs))
          : 0,
      errorCode: null,
      issue: null,
    }
  }
  if (raw.status === 'unreachable') {
    return {
      status: 'unreachable',
      proxyUrl: sanitizeProxyDisplayUrl(raw.proxyUrl),
      source: raw.source,
      latencyMs:
        typeof raw.latencyMs === 'number' && Number.isFinite(raw.latencyMs)
          ? Math.max(0, Math.round(raw.latencyMs))
          : 0,
      errorCode: safeText(raw.errorCode, 48),
      issue: null,
    }
  }
  if (raw.status === 'direct') {
    return {
      status: 'direct',
      proxyUrl: null,
      source: 'direct',
      latencyMs: null,
      errorCode: null,
      issue: null,
    }
  }
  return {
    status: 'invalid',
    proxyUrl: null,
    source: null,
    latencyMs: null,
    errorCode: null,
    issue: raw.issue === 'socks-credentials' ? 'socks-credentials' : 'invalid',
  }
}

function projectBalanceList(raw: readonly ProviderBalance[] | undefined): WireProviderBalance[] {
  if (!Array.isArray(raw)) return []
  return raw
    .map((entry): WireProviderBalance | null => {
      const label = safeText(entry.label, 80)
      const currency = safeText(entry.currency, 16)
      if (!label || !currency || typeof entry.amount !== 'number' || !Number.isFinite(entry.amount))
        return null
      return {
        label,
        amount: entry.amount,
        currency,
        expiresAt:
          typeof entry.expiresAt === 'number' && Number.isFinite(entry.expiresAt)
            ? entry.expiresAt
            : null,
      }
    })
    .filter((entry): entry is WireProviderBalance => entry !== null)
}

function projectPlanResets(raw: PlanResets | undefined): WirePlanResets | null {
  if (!raw || typeof raw !== 'object' || typeof raw.count !== 'number' || raw.count < 0) return null
  const each = Array.isArray(raw.each)
    ? raw.each
        .map((credit): WirePlanResetCredit | null => {
          const id = safeText(credit.id, 128)
          if (!id) return null
          return {
            id,
            until:
              typeof credit.until === 'number' && Number.isFinite(credit.until)
                ? credit.until
                : null,
          }
        })
        .filter((credit): credit is WirePlanResetCredit => credit !== null)
    : null
  return {
    count: Math.max(0, Math.floor(raw.count)),
    each,
    observedAt:
      typeof raw.observedAt === 'number' && Number.isFinite(raw.observedAt) ? raw.observedAt : 0,
  }
}

function projectAgentProvider(status: AgentStatus, provider: AgentProvider): WireAgentProvider {
  return {
    id: safeText(provider.id, 128) ?? provider.id,
    name: safeText(provider.name, 120) ?? provider.id,
    methods: Array.isArray(provider.methods)
      ? provider.methods.map((m) => ({
          type: m.type,
          label: safeText(m.label, 80) ?? m.type,
        }))
      : [],
    accounts: Array.isArray(provider.accounts)
      ? provider.accounts.map((acc) => ({
          id: safeText(acc.id, 128),
          label: safeText(acc.label, 120) ?? acc.method,
          method: acc.method,
          needsAuth: acc.needsAuth === true,
          active: acc.active === true,
        }))
      : [],
    canSetKey: Array.isArray(provider.methods) && provider.methods.some((m) => m.type === 'key'),
    loginKey: providerTerminalKey(status, provider),
    usage: provider.usage
      ? {
          state: provider.usage.state,
          limits: Array.isArray(provider.usage.limits)
            ? provider.usage.limits.map(toWireLimit)
            : [],
          balances: projectBalanceList(provider.usage.balances),
          observedAt:
            typeof provider.usage.observedAt === 'number' &&
            Number.isFinite(provider.usage.observedAt)
              ? provider.usage.observedAt
              : 0,
          error: safeText(provider.usage.error, 240),
        }
      : null,
  }
}

export function projectAgentPanel(
  status: AgentStatus,
  settings: SettingsFile,
  rawProxyHealth: ProxyHealthStatus | null,
): WireAgentPanel {
  const ordered = orderSignInMethods(status.authMethods ?? [], { remote: false, wsl: false })
  const recovery = resolveSignInRecovery({
    status,
    methods: ordered,
    remote: false,
    canRunTerminal: true,
    keyOnly: signsInWithKeyOnly(status.id),
    modelProviders: status.modelProviders !== undefined,
  })
  const proxyHealth = projectProxyHealth(rawProxyHealth)
  const proxyAffected = isAgentAffectedByProxyOutage(status.id, rawProxyHealth, settings)
  const resolvedCapabilities = resolveHarnessCapabilities(status.id, status.capabilities)
  const capabilitiesSummary = summarizeHarnessCapabilities(resolvedCapabilities)
  return {
    agentId: status.id,
    credentialExpired: recovery.credentialExpired,
    canClearCredentials: recovery.canClearCredentials,
    sharesSignIn: status.sharesSignIn === true,
    takesClaudeSettings: takesClaudeSettings(status.id),
    takesCodebuddySettings: takesCodebuddySettings(status.id),
    canListSessions: status.capabilities?.listSessions === true,
    proxyAffected,
    proxyHealth,
    providers: Array.isArray(status.providers)
      ? status.providers.map((p) => projectAgentProvider(status, p))
      : null,
    modelProviders: Array.isArray(status.modelProviders)
      ? status.modelProviders.map((p) => ({
          id: safeText(p.id, 120) ?? p.id,
          models: typeof p.models === 'number' && Number.isFinite(p.models) ? p.models : 0,
        }))
      : null,
    resets: projectPlanResets(status.resets),
    resetsError: safeText(status.resetsError, 48),
    balance: status.balance
      ? {
          state: status.balance.state,
          balances: projectBalanceList(status.balance.balances),
          observedAt:
            typeof status.balance.observedAt === 'number' &&
            Number.isFinite(status.balance.observedAt)
              ? status.balance.observedAt
              : 0,
          error: safeText(status.balance.error, 240),
        }
      : null,
    signInMethods: status.harnessId === 'antigravity' ? [] : signInMethods(status),
    capabilities: resolvedCapabilities.map((item) => ({
      id: item.id,
      status: item.status,
      gapReason: item.gapReason ?? null,
      note: item.note ?? null,
    })),
    capabilitiesSummary,
  }
}

export function projectClaudeSettings(
  agentId: AgentId,
  raw: ClaudeSettings,
): WireClaudeSettingsState {
  return {
    agentId,
    status: 'ready',
    promptCacheTtl:
      raw.promptCacheTtl === '5m' || raw.promptCacheTtl === '1h' ? raw.promptCacheTtl : null,
    defaultWindow:
      typeof raw.defaultWindow === 'number' && Number.isFinite(raw.defaultWindow)
        ? Math.round(raw.defaultWindow)
        : null,
    compact: Array.isArray(raw.compact)
      ? raw.compact
          .map((row) => {
            const model = safeText(row.model, 256)
            if (!model) return null
            return {
              model,
              name: safeText(row.name, 120),
              window:
                typeof row.window === 'number' && Number.isFinite(row.window)
                  ? Math.round(row.window)
                  : null,
            }
          })
          .filter(
            (row): row is { model: string; name: string | null; window: number | null } =>
              row !== null,
          )
      : [],
  }
}

export function projectCodebuddySettings(
  agentId: AgentId,
  raw: CodebuddySettings,
): WireCodebuddySettingsState {
  const site =
    raw.site === 'international' ||
    raw.site === 'china' ||
    raw.site === 'automatic' ||
    raw.site === 'other'
      ? raw.site
      : 'automatic'
  return {
    agentId,
    status: 'ready',
    site,
    otherSite: safeText(raw.otherSite, 160),
    shellOverrides: Array.isArray(raw.shellOverrides)
      ? raw.shellOverrides
          .map((item) => safeText(item, 64))
          .filter((item): item is string => item !== null)
      : [],
    keyOnly: signsInWithKeyOnly(agentId),
  }
}

export function projectImportableSessions(
  agentId: AgentId,
  result: { sessions: readonly ImportableSession[]; nextCursor: string | null },
): WireAgentSessionsPage {
  return {
    agentId,
    sessions: Array.isArray(result.sessions)
      ? result.sessions
          .map((entry): WireImportableSession | null => {
            const sessionId = safeText(entry.acpSessionId, 256)
            if (!sessionId) return null
            return {
              sessionId,
              title: safeText(entry.title, 200) ?? sessionId,
              updatedAt: safeText(entry.updatedAt, 64),
              cwd: entry.cwd ? safeText(compactPlace(entry.cwd), 160) : null,
              messageCount:
                typeof entry.messageCount === 'number' && Number.isFinite(entry.messageCount)
                  ? Math.max(0, Math.floor(entry.messageCount))
                  : null,
              imported: entry.imported === true,
              held: entry.held === true,
              model: safeText(entry.model, 128),
              firstPrompt: safeText(entry.firstPrompt, 200),
            }
          })
          .filter((entry): entry is WireImportableSession => entry !== null)
      : [],
    nextCursor: safeText(result.nextCursor, 512),
  }
}

export function projectDraftReport(raw: {
  draft: string | null
  agent: string | null
  fallbackFrom?: string | null
}): WireDraftReport {
  return {
    draft: safeText(raw.draft, 1500),
    agent: safeText(raw.agent, 80),
    fallbackFrom: safeText(raw.fallbackFrom ?? null, 80),
  }
}

function projectIdleRelease(raw: IdleReleaseState | null | undefined): WireIdleReleaseState | null {
  if (!raw || typeof raw !== 'object') return null
  const memory =
    raw.memory === 'plenty' ||
    raw.memory === 'tight' ||
    raw.memory === 'critical' ||
    raw.memory === 'unknown'
      ? raw.memory
      : 'unknown'
  const rule =
    raw.rule && typeof raw.rule === 'object'
      ? {
          now: raw.rule.now === true,
          outOfView: Number(raw.rule.outOfView) || 0,
          inView: Number(raw.rule.inView) || 0,
          limit: typeof raw.rule.limit === 'number' ? raw.rule.limit : null,
        }
      : null
  const fallback = Array.isArray(raw.fallback)
    ? raw.fallback.map((v) => safeText(v, 48)).filter((v): v is string => v !== null)
    : []
  return { memory, rule, fallback }
}

export function isUnsupportedPortError(error: unknown): boolean {
  const code = portErrorCode(error)
  return code === 'unknown_method' || code === 'unsupported' || code === 'unavailable'
}

export function mapAgentHostError(error: unknown, fallback: SafeErrorCode): PreviewError {
  if (error instanceof PreviewError) return error
  if (isUnsupportedPortError(error)) return new PreviewError('unsupported_op')
  const code = portErrorCode(error)
  switch (code) {
    case 'conflict':
      return new PreviewError('conflict')
    case 'agent_unavailable':
      return new PreviewError('agent_unavailable')
    case 'invalid_params':
      return new PreviewError('invalid_request')
    case 'not_found':
      return new PreviewError('not_found')
    case 'auth_required':
      return new PreviewError('auth_required')
    case 'restricted':
      return new PreviewError('operation_restricted')
    case 'busy':
      return new PreviewError('session_busy')
    default:
      return new PreviewError(toSafeErrorCode(error, fallback))
  }
}

function safePinnedModels(raw: readonly string[] | undefined): string[] {
  if (!Array.isArray(raw)) return []
  const out: string[] = []
  for (const item of raw) {
    const clean = safeText(item, 256)
    if (!clean || out.includes(clean)) continue
    out.push(clean)
    if (out.length >= MAX_PINNED_MODELS) break
  }
  return out
}

function projectEnvironment(raw: EnvironmentInfo | null | undefined): WireEnvironmentInfo | null {
  if (!raw || typeof raw !== 'object') return null
  const source =
    raw.source === 'pending' ||
    raw.source === 'login-shell' ||
    raw.source === 'inherited' ||
    raw.source === 'fallback'
      ? raw.source
      : 'fallback'
  return {
    source,
    resolvedAt:
      typeof raw.resolvedAt === 'number' && Number.isFinite(raw.resolvedAt) ? raw.resolvedAt : null,
    nodeVersion: safeText(raw.nodeVersion, 32),
    npmAvailable: typeof raw.npmPath === 'string' && raw.npmPath.trim().length > 0,
    warning: safeText(raw.warning, 200),
  }
}

const TASK_METHODS = new Set([
  'copy',
  'archive',
  'npm',
  'brew',
  'winget',
  'script',
  'pnpm',
  'bun',
  'yarn',
])

function fingerprintOf(parts: readonly (string | number | boolean | null | undefined)[]): string {
  return createHash('sha256')
    .update(parts.map((part) => String(part ?? '')).join('\0'))
    .digest('hex')
    .slice(0, 16)
}

function managedUpdateVersionOf(status: AgentStatus): string | null {
  if (!status.update) return null
  return safeText(
    status.release
      ? status.update.adapterVersion
      : (status.update.cliVersion ?? status.update.adapterVersion),
    48,
  )
}

export function findActiveAgentStatus(
  statuses: readonly AgentStatus[],
  agentId: AgentId,
): AgentStatus | null {
  for (const status of statuses) {
    if (
      status.id === agentId &&
      harnessOf(status.id) !== 'fake-agent' &&
      status.harnessId !== 'fake-agent' &&
      status.registered !== false &&
      !status.uninstalled &&
      !status.hidden
    ) {
      return status
    }
  }
  return null
}

/** Installation is also available from the catalog before an agent is registered. */
export function findHarnessTaskStatus(statuses: readonly AgentStatus[], id: AgentId) {
  if (!isDefaultAgent(id) || id === 'fake-agent') return findActiveAgentStatus(statuses, id)
  return statuses.find((s) => s.id === id && s.harnessId === id && s.isDefault) ?? null
}

const PROGRAM_METHODS = new Set([
  'npm',
  'pnpm',
  'bun',
  'yarn',
  'brew',
  'winget',
  'script',
  'native',
  'scoop',
  'choco',
  'cargo',
  'pip',
  'uv',
  'other',
])

function safeProgramMethod(value: unknown): string | null {
  return typeof value === 'string' && PROGRAM_METHODS.has(value) ? value : null
}

function safeProgramPath(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const clean = value.replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]+/gu, '').trim()
  if (!clean || clean.length > 32_767) return null
  return clean
}

export function foundHarnessProgram(status: Pick<AgentStatus, 'reason'>): string | null {
  const reason = status.reason
  return reason?.kind === 'cannot-run' && reason.missing?.found ? reason.missing.found : null
}

export function projectHarnessProgram(
  status: AgentStatus,
  settings: SettingsFile,
): WireHarnessProgram {
  const override = settings.agents[status.harnessId]?.binaryPath ?? status.binaryOverride ?? null
  const moved = status.movedBinary
  const movedTo = override && moved?.from === override ? safeProgramPath(moved.to) : null
  const overridePath = safeProgramPath(override)
  const chosen = movedTo ?? overridePath
  const program =
    status.program ??
    (status.binaryCommand ? { command: status.binaryCommand, onPath: true } : null)
  const commandRaw = status.cli?.command ?? program?.command ?? null
  const commandName = commandRaw ? basename(commandRaw) : ''
  const command = /^[a-z0-9_.+-]+$/i.test(commandName) ? safeText(commandName, 64) : null
  const kettuInstalls =
    (Boolean(status.package) && !status.package?.isSdk) || program?.onPath === false
  const kettuCopy = kettuInstalls && !status.cli && !override
  const unused = status.unusedProgram ?? null
  const path =
    chosen ??
    safeProgramPath(status.cli?.installed?.path) ??
    safeProgramPath(status.binaryPath) ??
    safeProgramPath(unused?.path) ??
    null
  const missing = status.reason?.kind === 'cannot-run' ? (status.reason.missing ?? null) : null
  const problem = status.cli?.installed?.problem ?? null
  const problemKind =
    problem &&
    (problem.kind === 'unsupported' || problem.kind === 'failed' || problem.kind === 'too-old')
      ? problem.kind
      : null
  const problemReason =
    problem?.kind === 'unsupported'
      ? safeText(problem.reason, 64)
      : problem?.kind === 'failed'
        ? safeText(problem.reason, 200)
        : problem?.kind === 'too-old'
          ? safeText(problem.minimum, 32)
          : null
  const unusedWhyKind = unused
    ? unused.why.kind === 'range' || unused.why.kind === 'manifest'
      ? unused.why.kind
      : 'other'
    : null
  const unusedWhyDetail = unused
    ? unused.why.kind === 'range'
      ? safeText(unused.why.range, 64)
      : unused.why.kind === 'manifest'
        ? null
        : safeText(unused.why.detail, 200)
    : null
  return {
    harnessId: status.harnessId,
    command,
    onPath: program?.onPath === true,
    canChoose: Boolean(program),
    customProgram: Boolean(override),
    kettuCopy,
    path,
    overridePath,
    movedTo,
    foundPath: safeProgramPath(missing?.found),
    missingPath: safeProgramPath(missing?.path),
    version:
      unused && kettuCopy
        ? safeText(unused.version, 48)
        : (versionOf(status) ?? safeText(status.cli?.installed?.version, 48)),
    method: safeProgramMethod(status.cli?.method),
    envVariable: safeText(status.cli?.installed?.variable, 64),
    problemKind,
    problemReason,
    unusedCommand: safeText(unused?.command, 64),
    unusedVersion: safeText(unused?.version, 48),
    unusedWhyKind,
    unusedWhyDetail,
  }
}

function harnessRow(status: AgentStatus, settings: SettingsFile): WireHarness {
  const installed = isHarnessInstalled(status)
  const disabled = status.disabled === true || settings.disabledAgents.includes(status.id)
  const running = status.task?.state === 'running'
  const failed = status.task?.state === 'failed'
  const managed = Boolean(status.release || status.package?.installed)
  const program =
    status.program ??
    (status.binaryCommand ? { command: status.binaryCommand, onPath: true } : null)
  const command = program?.command ?? status.cli?.command ?? status.binaryCommand
  const commandName = command ? basename(command) : ''
  const updateVersion =
    status.cli?.update?.version ?? status.cli?.newerVersion ?? managedUpdateVersionOf(status)
  const customProgram = Boolean(
    settings.agents[status.harnessId]?.binaryPath ?? status.binaryOverride,
  )
  const kettuInstalls =
    (Boolean(status.package) && !status.package?.isSdk) || program?.onPath === false
  const missing = status.reason?.kind === 'cannot-run' ? (status.reason.missing ?? null) : null
  return {
    id: status.harnessId,
    name: safeText(status.harnessName, 80) ?? status.harnessId,
    state: stateOf(status),
    installed,
    version: versionOf(status) ?? safeText(status.cli?.installed?.version, 48),
    packageName: safeText(status.package?.name, 80),
    packageInstalled: status.package?.installed === true,
    sdk: status.package?.isSdk === true,
    command: /^[a-z0-9_.+-]+$/i.test(commandName) ? safeText(commandName, 64) : null,
    onPath: program?.onPath === true,
    customProgram,
    canChooseProgram: Boolean(program),
    kettuCopy: kettuInstalls && !status.cli && !customProgram,
    programMethod: safeProgramMethod(status.cli?.method),
    hasUnusedProgram: Boolean(status.unusedProgram),
    missingCustomProgram: Boolean(missing),
    hasFoundProgram: Boolean(missing?.found),
    canRemoveProgram: !!status.uninstallCommand,
    managed,
    autoUpdate: status.automatic && !status.automatic.noChecksum ? status.automatic.on : null,
    canInstall: !disabled && !running && !installed,
    canUpdate: !disabled && !running && !!status.update && !status.automatic?.noChecksum,
    canUpdateCli: !disabled && !running && !!status.cli?.update,
    updateVersion: safeText(updateVersion, 48),
    checked: typeof status.updateCheckedAt === 'number',
    taskState: running ? 'running' : failed ? 'failed' : null,
    taskHasError: failed,
    updating: status.task?.kind === 'update',
    warning: status.versionWarning
      ? status.versionWarning.broken
        ? 'broken'
        : 'unsupported'
      : null,
  }
}

function projectInstallRoute(agentId: AgentId, route: InstallRoute): WireInstallRoute | null {
  // Never execute vendor shell scripts directly from Settings > Agents.
  if (!isSafeInstallRouteId(route.id)) return null
  const targetKind =
    route.details.what.kind === 'npm' ||
    route.details.what.kind === 'uvx' ||
    route.details.what.kind === 'archive' ||
    route.details.what.kind === 'command'
      ? route.details.what.kind
      : 'command'
  const targetName =
    route.details.what.kind === 'command' ? null : safeText(route.details.what.name, 80)
  const version = safeText(route.details.version, 48)
  const sourceKind =
    route.details.source.kind === 'npm' ||
    route.details.source.kind === 'registry' ||
    route.details.source.kind === 'vendor' ||
    route.details.source.kind === 'brew' ||
    route.details.source.kind === 'winget' ||
    route.details.source.kind === 'pypi'
      ? route.details.source.kind
      : 'vendor'
  const needs: WireInstallNeed[] = Array.isArray(route.details.needs)
    ? route.details.needs
        .map((need): WireInstallNeed | null => {
          if (need.kind === 'npm') {
            return { kind: 'npm', minimum: null, found: null, ok: need.ok === true }
          }
          if (need.kind === 'node' || need.kind === 'uv') {
            return {
              kind: need.kind,
              minimum: safeText(need.minimum, 32),
              found: safeText(need.found, 32),
              ok: need.ok === true,
            }
          }
          return null
        })
        .filter((need): need is WireInstallNeed => need !== null)
    : []
  const available = route.available === true
  const firstStart = route.firstStart === true
  const installable = available && !firstStart && needs.every((need) => need.ok)
  const sizeBytes =
    route.details.size &&
    typeof route.details.size.bytes === 'number' &&
    Number.isFinite(route.details.size.bytes) &&
    route.details.size.bytes >= 0
      ? Math.round(route.details.size.bytes)
      : null
  return {
    id: route.id,
    managedByKettu: route.id === 'copy' || route.id === 'archive',
    available,
    firstStart,
    installable,
    targetKind,
    targetName,
    version,
    sourceKind,
    sizeBytes,
    sizePackageOnly: route.details.size?.packageOnly === true,
    needs,
    fingerprint: fingerprintOf([
      'install',
      agentId,
      route.id,
      targetKind,
      targetName,
      version,
      sourceKind,
      installable,
    ]),
  }
}

export function projectInstallOffer(
  agentId: AgentId,
  status: AgentStatus,
  offer: InstallOffer,
  disabled: boolean,
): WireInstallOffer {
  const busy = status.task?.state === 'running'
  const missing = !isHarnessInstalled(status) || status.package?.installed === false
  const eligible = !disabled && !busy && missing
  const rawRoutes = Array.isArray(offer.routes) ? offer.routes : []
  const routes = rawRoutes
    .map((route) => projectInstallRoute(agentId, route))
    .filter((route): route is WireInstallRoute => route !== null)
    .sort((a, b) => {
      if (a.managedByKettu !== b.managedByKettu) return a.managedByKettu ? -1 : 1
      if (a.id === 'copy' && b.id !== 'copy') return -1
      if (b.id === 'copy' && a.id !== 'copy') return 1
      return 0
    })
  return {
    agentId,
    agentName: safeText(status.name, 80) ?? agentId,
    harnessName: safeText(status.harnessName, 80) ?? status.harnessId,
    eligible,
    busy,
    routes,
  }
}

export function projectUpdatePlan(
  agentId: AgentId,
  status: AgentStatus,
  disabled: boolean,
): WireUpdatePlan {
  const busy = status.task?.state === 'running'
  const hasUpdate = !!status.update && status.automatic?.noChecksum !== true
  const eligible = !disabled && !busy && hasUpdate
  const currentVersion = safeText(
    status.release?.version ?? status.package?.version ?? status.version ?? null,
    48,
  )
  const targetVersion = managedUpdateVersionOf(status)
  const adapterVersion = safeText(status.update?.adapterVersion ?? null, 48)
  const packageName = safeText(status.package?.name ?? null, 80)
  const isSdk = status.package?.isSdk === true
  const sourceKind: 'registry' | 'kettu' | 'npm' =
    status.release?.registry || status.automatic?.follows === 'registry'
      ? 'registry'
      : status.automatic?.follows === 'kettu'
        ? 'kettu'
        : 'npm'
  const downgrade = status.automatic?.back === true
  const fingerprint = eligible
    ? fingerprintOf([
        'update',
        agentId,
        currentVersion,
        targetVersion,
        adapterVersion,
        sourceKind,
        downgrade,
      ])
    : null
  return {
    agentId,
    agentName: safeText(status.name, 80) ?? agentId,
    harnessName: safeText(status.harnessName, 80) ?? status.harnessId,
    eligible,
    busy,
    currentVersion,
    targetVersion,
    adapterVersion,
    packageName,
    isSdk,
    sourceKind,
    downgrade,
    skipped: status.updateSkipped === true,
    fingerprint,
  }
}

export function verifyInstallPostStatus(
  postStatus: AgentStatus | null,
  updated: WireSettingsAgent | WireHarness | undefined,
  route: WireInstallRoute,
  cancelRequested: boolean,
): 'succeeded' | 'cancelled' | 'running' | 'failed' {
  if (!postStatus || !updated) return 'failed'
  if (
    postStatus.task?.state === 'failed' ||
    updated.taskState === 'failed' ||
    updated.taskHasError
  ) {
    return 'failed'
  }
  if (postStatus.task?.state === 'running' || updated.taskState === 'running') {
    return 'running'
  }
  const installed =
    updated.state !== 'missing' &&
    updated.state !== 'failed' &&
    updated.state !== 'unchecked' &&
    // The local uninstalled flag is cleared only after verifying the actual installation.
    (!updated.canInstall ||
      (postStatus.uninstalled && isHarnessInstalled({ ...postStatus, uninstalled: false }))) &&
    !(postStatus.package && !postStatus.package.installed)
  if (!installed) return cancelRequested ? 'cancelled' : 'failed'
  if (route.managedByKettu && route.version) {
    const reported = [
      safeText(postStatus.version, 48),
      safeText(postStatus.release?.version, 48),
      safeText(postStatus.package?.version, 48),
    ].filter((v): v is string => v !== null)
    if (reported.length > 0 && !reported.includes(route.version)) {
      return cancelRequested ? 'cancelled' : 'failed'
    }
  }
  return 'succeeded'
}

export function verifyUpdatePostStatus(
  postStatus: AgentStatus | null,
  updated: WireSettingsAgent | WireHarness | undefined,
  plan: WireUpdatePlan,
  cancelRequested: boolean,
): 'succeeded' | 'cancelled' | 'running' | 'failed' {
  if (!postStatus || !updated) return 'failed'
  if (
    postStatus.task?.state === 'failed' ||
    updated.taskState === 'failed' ||
    updated.taskHasError
  ) {
    return 'failed'
  }
  if (postStatus.task?.state === 'running' || updated.taskState === 'running') {
    return 'running'
  }
  if (updated.state === 'missing' || updated.state === 'failed' || updated.state === 'unchecked') {
    return cancelRequested ? 'cancelled' : 'failed'
  }
  if (postStatus.update !== null && managedUpdateVersionOf(postStatus) === plan.targetVersion) {
    return cancelRequested ? 'cancelled' : 'failed'
  }
  const expectedVersions = [plan.targetVersion, plan.adapterVersion].filter(
    (v): v is string => v !== null,
  )
  if (expectedVersions.length > 0) {
    const reported = [
      safeText(postStatus.version, 48),
      safeText(postStatus.release?.version, 48),
      safeText(postStatus.package?.version, 48),
    ].filter((v): v is string => v !== null)
    if (reported.length === 0 || !reported.some((v) => expectedVersions.includes(v))) {
      return cancelRequested ? 'cancelled' : 'failed'
    }
  }
  return 'succeeded'
}

export function projectAutoCompact(
  agentId: AgentId,
  raw: AutoCompactSettings,
): WireAutoCompactState {
  const unit: CompactUnit =
    raw.unit === 'window' ||
    raw.unit === 'trigger' ||
    raw.unit === 'percent' ||
    raw.unit === 'reserve'
      ? raw.unit
      : 'trigger'
  const min = typeof raw.min === 'number' && Number.isFinite(raw.min) ? raw.min : 0
  const max = typeof raw.max === 'number' && Number.isFinite(raw.max) ? raw.max : min
  const steps = compactSteps({ unit, min, max })
  const models: WireAutoCompactRow[] | null = Array.isArray(raw.models)
    ? raw.models
        .map((row): WireAutoCompactRow | null => {
          const model = safeText(row.model, 256)
          if (!model) return null
          return {
            model,
            name: safeText(row.name, 120),
            value:
              typeof row.value === 'number' && Number.isFinite(row.value)
                ? Math.round(row.value)
                : null,
            other: safeText(row.other, 64),
          }
        })
        .filter((row): row is WireAutoCompactRow => row !== null)
    : null
  return {
    agentId,
    status: 'ready',
    unit,
    min,
    max,
    steps,
    all: typeof raw.all === 'number' && Number.isFinite(raw.all) ? Math.round(raw.all) : null,
    allOther: safeText(raw.allOther, 64),
    models,
  }
}

interface LightModelChoice {
  id: string
  name: string
  group: string | null
  provider: boolean
}

async function lightSources(port: HostRequester) {
  const [listed, light, options, configs] = await Promise.all([
    port.request('agents.list', undefined),
    port.request('agents.lightAgents', undefined),
    port.request('agents.options', undefined),
    port.request('agentProviders.listAll', undefined),
  ])
  const byId = new Map(listed.map((status) => [status.id, status]))
  // Preserve the host's order. In particular, an empty list means there are no
  // agents that can remove their temporary sessions without leaving history.
  const statuses = light.agents.flatMap(({ agentId }) => {
    const status = byId.get(agentId)
    if (
      !status ||
      !isAgentId(agentId) ||
      harnessOf(agentId) === 'fake-agent' ||
      status.registered === false ||
      status.uninstalled ||
      status.hidden ||
      status.disabled
    )
      return []
    return [{ ...status, harnessId: harnessOf(agentId) }]
  })
  return { statuses, configs, options: new Map(options.map((entry) => [entry.agentId, entry])) }
}

/** The first read may launch a CLI. Only the explicit menu-open path requests it. */
export async function lightModelChoices(port: HostRequester, read: boolean) {
  let sources = await lightSources(port)
  const failures = new Set<AgentId>()
  if (read) {
    const first = sources.statuses.filter(({ id, harnessId }) => {
      const entry = sources.options.get(id)
      return (
        (!entry || entry.provisional) &&
        !(supportsModelProviders(harnessId) && sources.configs[id]?.officialDisabled)
      )
    })
    await Promise.all(
      first.map(async ({ id }) => {
        try {
          await port.request('agents.readFirstOptions', { agentId: id })
        } catch {
          failures.add(id)
        }
      }),
    )
    // Reading options can change availability, bindings or sign-in status.
    if (first.length) sources = await lightSources(port)
  }
  const { statuses, configs, options } = sources
  const providers = statuses.some(
    ({ id, harnessId }) => supportsModelProviders(harnessId) && configs[id]?.bindings.length,
  )
    ? await port.request('providers.list', undefined)
    : []
  // Let the execution-time resolver handle endpoint compatibility, enabled models
  // and bindings with a main model but no model catalog.
  const bound = workflowAgents({
    statuses,
    options: () => null,
    catalog: [],
    marketplace: { mcp: [], skills: [] },
    agentProviders: (id) => configs[id],
    providers,
  })
  const byProvider = new Map(providers.map((provider) => [provider.id, provider]))
  return statuses.map(({ id, harnessId }) => {
    const models: LightModelChoice[] = []
    if (!(supportsModelProviders(harnessId) && configs[id]?.officialDisabled)) {
      const option = options
        .get(id)
        ?.config.find((o) => o.category === 'model' && o.type === 'select')
      if (option) {
        const choices = (option.choices ?? []).filter(
          (c) =>
            c.shownAs === undefined &&
            !c.value.startsWith('kettu_') &&
            !decodeProviderModelChoice(c.value),
        )
        const groups = new Map(choices.map((c) => [c.value, safeText(c.group, 128)]))
        try {
          for (const choice of selectChoices(id, { ...option, choices })) {
            models.push({ ...choice, group: groups.get(choice.id) ?? null, provider: false })
          }
        } catch {
          failures.add(id)
        }
      }
    }
    for (const model of bound.find((agent) => agent.id === id)?.models ?? []) {
      const decoded = decodeProviderModelChoice(model.value)
      if (!decoded || safeText(model.value, 1024) !== model.value) continue
      const provider = byProvider.get(decoded.providerId)
      const entry = provider?.models.find((m) => m.id === decoded.modelId)
      const name = safeText(entry?.name, 256) ?? decoded.modelId
      const group = safeText(provider?.name, 128)
      models.push({ id: model.value, name, group, provider: true })
    }
    return { id, models, failed: failures.has(id) }
  })
}

export async function buildAgentsOverview(
  port: HostRequester,
  settings: SettingsFile,
  opts?: { requireOptions?: boolean; statuses?: AgentStatus[] },
): Promise<WireAgentsOverview> {
  const statusesPromise =
    opts?.statuses !== undefined
      ? Promise.resolve(opts.statuses)
      : port.request('agents.list', undefined)
  const optionsPromise = opts?.requireOptions
    ? port.request('agents.options', undefined)
    : port.request('agents.options', undefined).catch((): AgentOptions[] => [])
  const [statuses, optionsList, lightResult, idleResult, envResult, proxyHealthResult] =
    await Promise.all([
      statusesPromise,
      optionsPromise,
      port
        .request('agents.lightAgents', undefined)
        .catch((): { agents: { agentId: AgentId }[] } => ({ agents: [] })),
      port.request('sessions.idleRelease', undefined).catch((): IdleReleaseState | null => null),
      port.request('agents.environment', undefined).catch((): EnvironmentInfo | null => null),
      port.request('proxy.status', undefined).catch((): ProxyHealthStatus | null => null),
    ])

  const optionsById = new Map<AgentId, AgentOptions>()
  for (const entry of optionsList) optionsById.set(entry.agentId, entry)

  const lightIds = new Set<AgentId>(lightResult.agents.map((a) => a.agentId))
  const byId = new Map<AgentId, AgentStatus>()
  const harnesses = new Map<HarnessId, WireHarness>()
  const addable: WireAddableHarness[] = []

  for (const status of statuses) {
    if (
      !isAgentId(status.id) ||
      harnessOf(status.id) === 'fake-agent' ||
      status.harnessId === 'fake-agent'
    ) {
      continue
    }
    if (status.registered !== false && !status.uninstalled && !status.hidden) {
      byId.set(status.id, status)
    }
    if (isDefaultAgent(status.id) && status.harnessId === status.id && status.isDefault) {
      harnesses.set(status.id, harnessRow(status, settings))
    }
    const installed = !status.uninstalled && hasProgram(status) && !awaitsPackage(status)
    if (
      isDefaultAgent(status.id) &&
      installed &&
      (status.registered === false || MULTI_AGENT_HARNESSES.includes(status.harnessId))
    ) {
      addable.push({
        harnessId: status.harnessId,
        harnessName: safeText(status.harnessName, 80) ?? status.harnessId,
        version: versionOf(status),
        canUseDefault: status.registered === false || status.hidden === true,
        takesKey: !!status.apiKey,
        providers: supportsModelProviders(status.harnessId),
        nativeSources: status.modelProviders !== undefined,
        command: safeText(status.cli?.command, 80),
        multiAgent: MULTI_AGENT_HARNESSES.includes(status.harnessId),
        isolationMinimum:
          status.isolation?.supported === false ? safeText(status.isolation.minVersion, 32) : null,
      })
    }
  }

  const now = Date.now()
  const agents: WireSettingsAgent[] = []
  for (const id of sortAgentIds(byId.keys(), settings.agentOrder)) {
    const status = byId.get(id)!
    const orderedMethods = orderSignInMethods(status.authMethods ?? [], {
      remote: false,
      wsl: false,
    })
    const recovery = resolveSignInRecovery({
      status,
      methods: orderedMethods,
      remote: false,
      canRunTerminal: true,
      keyOnly: signsInWithKeyOnly(status.id),
      modelProviders: status.modelProviders !== undefined,
    })
    const proxyAffected = isAgentAffectedByProxyOutage(id, proxyHealthResult, settings)
    const rawLimits = Array.isArray(status.limits) ? status.limits : []
    const summary = summarizeAgentPlanLimits(rawLimits, { harnessId: status.harnessId, now })
    const observed = rawLimits.reduce(
      (max, item) =>
        typeof item.observedAt === 'number' && item.observedAt > max ? item.observedAt : max,
      0,
    )
    const account = status.account && status.account.kind !== 'none' ? status.account : null
    const entry = optionsById.get(id)
    const disabled = status.disabled === true || settings.disabledAgents.includes(id)
    const updateVersion = safeText(
      status.cli?.update?.version ??
        status.cli?.newerVersion ??
        status.update?.cliVersion ??
        status.update?.adapterVersion ??
        null,
      48,
    )
    const updateAvailable = Boolean(status.update || status.cli?.update || status.cli?.newerVersion)
    const cliProblemRaw = status.cli?.installed?.problem ?? null
    const cliProblem =
      cliProblemRaw &&
      (cliProblemRaw.kind === 'unsupported' ||
        cliProblemRaw.kind === 'failed' ||
        cliProblemRaw.kind === 'too-old')
        ? cliProblemRaw.kind
        : null
    const cliMinimumVersion =
      cliProblemRaw && cliProblemRaw.kind === 'too-old' ? safeText(cliProblemRaw.minimum, 32) : null
    const state = stateOf(status)
    const taskRunning = status.task?.state === 'running'
    const taskKind =
      status.task && (status.task.kind === 'install' || status.task.kind === 'update')
        ? status.task.kind
        : null
    const taskState =
      status.task && (status.task.state === 'running' || status.task.state === 'failed')
        ? status.task.state
        : null
    const taskMethod =
      status.task?.method && TASK_METHODS.has(status.task.method) ? status.task.method : null
    const canInstall =
      !disabled && !taskRunning && (state === 'missing' || status.package?.installed === false)
    const canUpdate =
      !disabled && !taskRunning && !!status.update && status.automatic?.noChecksum !== true
    const models = safeChoices(id, entry, 'model')
    const roleEfforts = new Map<string, WireSettingsChoice[]>([
      ['', safeChoices(id, entry, 'thought_level')],
    ])
    for (const model of models) {
      const level = entry?.levels?.[model.id]
      if (entry && level?.type === 'select' && level.category === 'thought_level') {
        const choices = safeChoices(id, { ...entry, config: [level] }, 'thought_level')
        if (choices.length) roleEfforts.set(model.id, choices)
      }
    }
    agents.push({
      id,
      name: safeText(status.name, 80) ?? id,
      harnessId: status.harnessId,
      harnessName: safeText(status.harnessName, 80) ?? status.harnessId,
      isDefault: status.isDefault,
      disabled,
      color: agentColor(settings.addedAgents, id) ?? status.color ?? null,
      state,
      detail: safeText(status.detail, 200),
      version: versionOf(status),
      accountKind: status.account?.kind ?? 'none',
      accountEmail: safeText(account?.email, 160),
      accountLabel: safeText(account?.label, 120),
      accountTier: safeText(account?.tier, 60),
      reportsLimits: status.capabilities?.reports === true,
      limitsReason: status.limitsReason ?? null,
      limitsError: safeText(status.limitsError, 240),
      observedAt: observed > 0 ? observed : null,
      primaryLimit: summary.primary ? toWireLimit(summary.primary) : null,
      limits: rawLimits.map(toWireLimit),
      exhaustedSecondary: summary.exhaustedSecondary
        .map((item) => safeText(item.pool || item.limit.label, 64))
        .filter((v): v is string => v !== null),
      apiKeySet: status.apiKey ? status.apiKey.set : null,
      canLogout: status.canLogout === true,
      signedIn: status.signIn === 'signed-in',
      credentialExpired: recovery.credentialExpired,
      canClearCredentials: recovery.canClearCredentials,
      signInMethods: status.harnessId === 'antigravity' ? [] : signInMethods(status),
      googleSignIn: googleSignIn(status),
      proxy: publicProxy(settings.agentProxies[id] ?? { mode: 'follow' }),
      proxyAffected,
      sharesSignIn: status.sharesSignIn === true,
      isolationMode: status.isolation?.mode ?? null,
      isolationSharedConfig:
        typeof status.isolation?.sharedConfig === 'boolean' ? status.isolation.sharedConfig : null,
      takesStartMode: takesStartMode(id),
      takesOptionalPermissionModes: takesOptionalPermissionModes(id),
      startMode: settings.startModes?.[id] ?? null,
      modes: safeChoices(id, entry, 'mode'),
      models,
      roleEfforts: Object.fromEntries(roleEfforts),
      pinnedModels: safePinnedModels(entry?.pinned),
      takesAutoCompact: takesAutoCompact(id),
      takesClaudeSettings: takesClaudeSettings(id),
      takesCodebuddySettings: takesCodebuddySettings(id),
      canListSessions: status.capabilities?.listSessions === true,
      resetsCount:
        typeof status.resets?.count === 'number' && status.resets.count > 0
          ? Math.floor(status.resets.count)
          : 0,
      updateAvailable,
      updateVersion,
      updateSkipped: status.updateSkipped === true,
      updateCheckedAt:
        typeof status.updateCheckedAt === 'number' && Number.isFinite(status.updateCheckedAt)
          ? status.updateCheckedAt
          : null,
      cliCommand: safeText(status.cli?.command, 48),
      cliFound: status.cli ? status.cli.installed !== null : null,
      cliVersion: safeText(status.cli?.installed?.version, 48),
      cliProblem,
      cliMinimumVersion,
      cliCheckable: status.cli?.checkable === true,
      canInstall,
      canUpdate,
      managedUpdateVersion: managedUpdateVersionOf(status),
      updateDowngrade: status.automatic?.back === true,
      taskKind,
      taskState,
      taskMethod,
      taskHasError: taskState === 'failed',
      canBeLightTask: !disabled && lightIds.has(id),
    })
  }

  return {
    agents,
    harnesses: [...harnesses.values()],
    addable,
    idleRelease: projectIdleRelease(idleResult),
    environment: projectEnvironment(envResult),
    proxyHealth: projectProxyHealth(proxyHealthResult),
    piPermissionModes: piPermissionModesEnabled(settings),
    maxPinnedModels: MAX_PINNED_MODELS,
  }
}
