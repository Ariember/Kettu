// Credential-free projection of agent statuses, options and idle-release state
// for GPUI Settings > Agents.
import { homedir } from 'node:os'
import { basename, relative } from 'node:path'
import {
  MAX_PINNED_MODELS,
  type AgentDetails,
  type AgentOptions,
  type AgentStatus,
  type AutoCompactSettings,
  type EnvironmentInfo,
  type PlanLimit,
} from '@shared/agent-host'
import {
  harnessOf,
  isAgentId,
  isDefaultAgent,
  MULTI_AGENT_HARNESSES,
  sortAgentIds,
  takesStartMode,
  type AgentId,
  type HarnessId,
} from '@shared/agents'
import { compactSteps, takesAutoCompact, type CompactUnit } from '@shared/auto-compact'
import type { IdleReleaseState } from '@shared/idle-release'
import { redactLogText } from '@shared/log/process-log'
import { limitLevel, summarizeAgentPlanLimits, type LimitLevel } from '@shared/plan-limits'
import { portErrorCode } from '@shared/port-rpc'
import { agentColor, type SettingsFile } from '@shared/settings'
import { selectChoices } from './live-agents'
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
  isolationMode: 'file' | 'keychain' | null
  isolationSharedConfig: boolean | null
  takesStartMode: boolean
  startMode: string | null
  modes: WireSettingsChoice[]
  models: WireSettingsChoice[]
  pinnedModels: string[]
  takesAutoCompact: boolean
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
  canBeLightTask: boolean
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

export interface WireAgentsOverview {
  agents: WireSettingsAgent[]
  addable: WireAddableHarness[]
  idleRelease: WireIdleReleaseState | null
  environment: WireEnvironmentInfo | null
  maxPinnedModels: number
}

export interface WireAgentConfigPlace {
  id: string
  label: string
  exists: boolean
  envVar: string | null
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
  category: 'model' | 'mode',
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

export async function buildAgentsOverview(
  port: HostRequester,
  settings: SettingsFile,
  opts?: { requireOptions?: boolean },
): Promise<WireAgentsOverview> {
  const optionsPromise = opts?.requireOptions
    ? port.request('agents.options', undefined)
    : port.request('agents.options', undefined).catch((): AgentOptions[] => [])
  const [statuses, optionsList, lightResult, idleResult, envResult] = await Promise.all([
    port.request('agents.list', undefined),
    optionsPromise,
    port
      .request('agents.lightAgents', undefined)
      .catch((): { agents: { agentId: AgentId }[] } => ({ agents: [] })),
    port.request('sessions.idleRelease', undefined).catch((): IdleReleaseState | null => null),
    port.request('agents.environment', undefined).catch((): EnvironmentInfo | null => null),
  ])

  const optionsById = new Map<AgentId, AgentOptions>()
  for (const entry of optionsList) optionsById.set(entry.agentId, entry)

  const lightIds = new Set<AgentId>(lightResult.agents.map((a) => a.agentId))
  const hasLightList = lightIds.size > 0
  const byId = new Map<AgentId, AgentStatus>()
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
    const installed =
      !status.uninstalled &&
      status.state !== 'not-installed' &&
      !(status.package && !status.package.installed)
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
        multiAgent: MULTI_AGENT_HARNESSES.includes(status.harnessId),
      })
    }
  }

  const now = Date.now()
  const agents: WireSettingsAgent[] = []
  for (const id of sortAgentIds(byId.keys())) {
    const status = byId.get(id)!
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
    agents.push({
      id,
      name: safeText(status.name, 80) ?? id,
      harnessId: status.harnessId,
      harnessName: safeText(status.harnessName, 80) ?? status.harnessId,
      isDefault: status.isDefault,
      disabled,
      color: agentColor(settings.addedAgents, id) ?? status.color ?? null,
      state: stateOf(status),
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
      isolationMode: status.isolation?.mode ?? null,
      isolationSharedConfig:
        typeof status.isolation?.sharedConfig === 'boolean' ? status.isolation.sharedConfig : null,
      takesStartMode: takesStartMode(id),
      startMode: settings.startModes?.[id] ?? null,
      modes: safeChoices(id, entry, 'mode'),
      models: safeChoices(id, entry, 'model'),
      pinnedModels: safePinnedModels(entry?.pinned),
      takesAutoCompact: takesAutoCompact(id),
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
      canBeLightTask: hasLightList ? lightIds.has(id) : !disabled,
    })
  }

  return {
    agents,
    addable,
    idleRelease: projectIdleRelease(idleResult),
    environment: projectEnvironment(envResult),
    maxPinnedModels: MAX_PINNED_MODELS,
  }
}
