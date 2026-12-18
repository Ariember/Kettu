// Credential-free projection of agent statuses, options and idle-release state
// for GPUI Settings > Agents.
import { createHash } from 'node:crypto'
import { homedir } from 'node:os'
import { basename, relative } from 'node:path'
import {
  MAX_PINNED_MODELS,
  type AgentDetails,
  type AgentOptions,
  type AgentStatus,
  type AutoCompactSettings,
  type EnvironmentInfo,
  type InstallOffer,
  type InstallRoute,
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
  const missing = stateOf(status) === 'missing' || status.package?.installed === false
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
  const hasUpdate = status.update !== null && status.automatic?.noChecksum !== true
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
  updated: WireSettingsAgent | undefined,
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
    !updated.canInstall &&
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
  updated: WireSettingsAgent | undefined,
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
  const [statuses, optionsList, lightResult, idleResult, envResult] = await Promise.all([
    statusesPromise,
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
      !disabled && !taskRunning && status.update !== null && status.automatic?.noChecksum !== true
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
      canInstall,
      canUpdate,
      managedUpdateVersion: managedUpdateVersionOf(status),
      updateDowngrade: status.automatic?.back === true,
      taskKind,
      taskState,
      taskMethod,
      taskHasError: taskState === 'failed',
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
