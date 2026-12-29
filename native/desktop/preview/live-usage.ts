// Live usage service for GPUI --live mode. Reads real host usage and plan-limit data
// with strict parameter validation and credential-free wire payloads.
import { randomUUID } from 'node:crypto'
import { lstat, mkdir, open, readFile, rename, unlink } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { platform } from 'node:process'
import type { AgentStatus, HostEvent, PlanLimit } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import {
  reconcileExternalQuotas,
  selectDenoisedExternalCards,
  type ExternalQuotaCard,
  type ExternalQuotaSnapshot,
  type ExternalQuotaSourceKind,
  type ExternalQuotaSourceRef,
  type ExternalQuotaSourceState,
  type MergedQuotaProvenance,
  type NativeDedupCardInput,
} from '@shared/external-quotas'
import { formatPlanPoolTitle, groupPlanCardModelPools, windowParts } from '@shared/plan-limits'
import { isQuotaSortMode, type QuotaSortMode } from '@shared/plan-quota'
import type {
  ClockRequest,
  ClockZone,
  DayUsage,
  HourUsage,
  ModelUsage,
  ProjectUsage,
  TokenParts,
  UsageScope,
  UsageSource,
  UsageStatus,
  UsageSummary,
} from '@shared/usage'
import { isAbsolutePath, isInside } from '../../../src/agent-host/paths'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

export const USAGE_QUOTA_PREFS_FILE = 'usage-quota-prefs.json'
const MAX_PREFS_FILE_BYTES = 128 * 1024
const MAX_CARD_ORDER_ITEMS = 256
const MAX_SOURCE_PREF_ITEMS = 128
const MAX_CARD_KEY_CHARS = 200

const DAY_MS = 86_400_000
const HOUR_MS = 3_600_000
const QUARTER_MS = 900_000
const HEATMAP_WEEKS = 53
const CLOCK_DAYS = 30
const MAX_USAGE_DAYS = 18_263
const MAX_MODEL_CHARS = 512
const MAX_PROJECT_CHARS = 32_768
const MAX_DISPLAY_CHARS = 160
const MAX_ARRAY_ITEMS = 20_000

const RANGE_KINDS = new Set(['1', '7', '30', '90', '365', 'all', 'custom'] as const)
type RangeKind = '1' | '7' | '30' | '90' | '365' | 'all' | 'custom'

const LOAD_KEYS = new Set([
  'action',
  'range',
  'from',
  'to',
  'scope',
  'model',
  'project',
  'firstDay',
])
const STATUS_KEYS = new Set(['action'])
const LIMITS_KEYS = new Set(['action', 'refresh', 'agentId'])
const EXTERNAL_QUOTAS_KEYS = new Set(['action'])
const REFRESH_EXTERNAL_QUOTAS_KEYS = new Set(['action', 'sourceKey', 'force'])
const SAVE_QUOTA_PREFS_KEYS = new Set([
  'action',
  'quotaSort',
  'cardOrder',
  'ringSources',
  'collapsedSources',
])
const SOURCE_KEY_RE = /^(plugin:[A-Za-z0-9._:/-]{1,120}|provider:[a-z0-9][a-z0-9_-]{0,63})$/
const EXTERNAL_SOURCE_STATES: ReadonlySet<string> = new Set<ExternalQuotaSourceState>([
  'ready',
  'reading',
  'needs_setup',
  'disabled',
  'error',
])

interface DayRange {
  from: number
  to: number
}

interface ParsedLoadRequest {
  action: 'load' | 'sync'
  range: RangeKind
  from?: number
  to?: number
  scope: UsageScope
  model?: string
  project?: string
  firstDay: number
}

type ParsedLimitsRequest = {
  action: 'limits'
  refresh?: boolean
  agentId?: string
}

type ParsedExternalQuotasRequest =
  | { action: 'externalQuotas' }
  | { action: 'refreshExternalQuotas'; sourceKey?: string; force?: boolean }

export interface WireUsageQuotaPrefs {
  quotaSort: QuotaSortMode
  cardOrder: string[]
  ringSources: string[]
  collapsedSources: string[]
}

type ParsedSaveQuotaPrefsRequest = {
  action: 'saveQuotaPrefs'
  prefs: WireUsageQuotaPrefs
}

type ParsedRequest =
  | { action: 'status' }
  | ParsedLimitsRequest
  | ParsedExternalQuotasRequest
  | ParsedSaveQuotaPrefsRequest
  | ParsedLoadRequest

export interface WireTokenParts {
  input: number
  output: number
  reasoning: number
  cacheRead: number
  cacheWrite: number
  requests: number
  unknownRequests?: number
  turns: number
  cost: number | null
  unpricedTokens: number
  cacheSaved: number
}

export interface WireDayUsage extends WireTokenParts {
  day: number
  agentId: string
}

export interface WireHourUsage extends WireTokenParts {
  hour: number
  agentId: string
}

export interface WireModelUsage extends WireTokenParts {
  agentId: string
  model: string
}

export interface WireProjectUsage extends WireTokenParts {
  agentId: string
  project: string | null
  name: string | null
  scratch: boolean
}

export interface WireUsageSummary {
  days: WireDayUsage[]
  clock: WireHourUsage[]
  models: WireModelUsage[]
  projects: WireProjectUsage[]
  sources: Record<string, UsageSource>
  first: number | null
  agents: string[]
  pricesAsOf: string
}

export interface WireScanProgress {
  files: number
  bytes: number
  doneFiles: number
  doneBytes: number
}

export interface WireUsageStatus {
  fromComputer: boolean
  scanning: WireScanProgress | null
  recordSince: number | null
  unavailable: boolean
  latestSyncedAt: number | null
  foundAgents: string[]
  logEarliest: number | null
  hasLogError: boolean
}

export interface WirePlanAmount {
  used: number
  total: number
  unit: string
}

export interface WirePlanBalance {
  label: string
  amount: number
  currency: string
}

export interface WirePlanLimit {
  window: string
  label: string
  state: 'ok' | 'warning' | 'reached'
  usedPercent: number | null
  resetsAt: number | null
  observedAt: number
  /** The model pool column the window shows in, such as Antigravity's "Gemini"; null for one ring. */
  pool: string | null
  amount?: WirePlanAmount | null
  models?: string[]
  extraUsage?: boolean
  kind?: string | null
  count?: number | null
  scope?: string | null
}

export interface WireQuotaProvenance {
  kind: 'native' | ExternalQuotaSourceKind
  sourceKey: string
  title: string
  observedAt: number | null
  winner: boolean
}

export interface WirePlanCard {
  id: string
  agentId: string
  harnessId: string
  agentName?: string
  name: string
  tier: string | null
  limits: WirePlanLimit[]
  balances?: WirePlanBalance[]
  provenance?: WireQuotaProvenance[]
  mergedExternalCount?: number
}

export interface WireExternalQuotaSource {
  sourceKey: string
  kind: ExternalQuotaSourceKind
  id: string
  pluginId?: string
  providerId?: string
  title: string
  description?: string | null
  state: ExternalQuotaSourceState
  readAt: number | null
  hasError: boolean
  minRefreshSeconds: number
}

export interface WireExternalQuotaCard {
  key: string
  skipInRing?: true
  id: string
  sourceKey: string
  sourceKind: ExternalQuotaSourceKind
  sourceTitle: string
  title: string
  brand: string | null
  tier: string | null
  pooledCount: number | null
  limits: WirePlanLimit[]
  balances: WirePlanBalance[]
  state: 'ready' | 'stale' | 'error'
  hasError: boolean
  observedAt: number
  activeRoute: boolean
  providerId?: string
  provenance: WireQuotaProvenance[]
}

export interface WireExternalQuotaGroup {
  source: WireExternalQuotaSource
  cards: WireExternalQuotaCard[]
  mergedCount: number
  hiddenBecauseAllMerged: boolean
}

export interface WireExternalQuotas {
  groups: WireExternalQuotaGroup[]
  hiddenMergedCount: number
  totalMergedCount: number
  updatedAt: number
}

export interface WireUsageSnapshot {
  action: 'load' | 'sync'
  generatedAt: number
  today: number
  range: RangeKind
  scope: UsageScope
  rangeFrom: number
  rangeTo: number
  clockFrom: number
  clockTo: number
  compareKind: 'before' | 'sameTime' | 'since'
  compareFrom: number
  compareTo: number
  starts: number[]
  hourStarts: number[] | null
  summary: WireUsageSummary
  recentDays?: WireDayUsage[]
  hoursSummary: WireUsageSummary | null
  sameTimeSummary: WireUsageSummary | null
  status: WireUsageStatus
  limits: WirePlanCard[]
  externalQuotas: WireExternalQuotas
  quotaPrefs: WireUsageQuotaPrefs
  unreportedAgents: string[]
  agentNames: Record<string, string>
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

function nonNegNum(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : 0
}

function optTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function safeDisplayLabel(value: unknown, maxLen = MAX_DISPLAY_CHARS): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen) return null
  if (/[@\r\n]|[\p{Cc}\ud800-\udfff]|:\/\//u.test(trimmed)) return null
  return trimmed
}

function safeModelName(value: unknown): string {
  if (typeof value !== 'string') return ''
  if (value.length > MAX_MODEL_CHARS || hasForbiddenChars(value)) return ''
  return value
}

function folderBasename(projectPath: string): string {
  const trimmed = projectPath.replace(/[\\/]+$/, '')
  if (!trimmed) return projectPath
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  return sep >= 0 ? trimmed.slice(sep + 1) || trimmed : trimmed
}

function isRealAgent(agentId: unknown): agentId is string {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) !== 'fake-agent'
}

function sanitizeParts(parts: TokenParts): WireTokenParts {
  return {
    input: nonNegNum(parts.input),
    output: nonNegNum(parts.output),
    reasoning: nonNegNum(parts.reasoning),
    cacheRead: nonNegNum(parts.cacheRead),
    cacheWrite: nonNegNum(parts.cacheWrite),
    requests: nonNegInt(parts.requests),
    ...(parts.unknownRequests && { unknownRequests: nonNegInt(parts.unknownRequests) }),
    turns: nonNegInt(parts.turns),
    cost:
      typeof parts.cost === 'number' && Number.isFinite(parts.cost) && parts.cost >= 0
        ? parts.cost
        : null,
    unpricedTokens: nonNegNum(parts.unpricedTokens),
    cacheSaved: nonNegNum(parts.cacheSaved),
  }
}

function sanitizeStatus(status: UsageStatus): WireUsageStatus {
  let latestSyncedAt: number | null = null
  let logEarliest: number | null = null
  let hasLogError = false
  const foundAgents: string[] = []
  const seen = new Set<string>()
  for (const log of Array.isArray(status.logs) ? status.logs : []) {
    if (!isRealAgent(log.agentId)) continue
    const synced = optTimestamp(log.syncedAt)
    if (synced !== null && (latestSyncedAt === null || synced > latestSyncedAt)) {
      latestSyncedAt = synced
    }
    if (log.error) hasLogError = true
    if (log.found === true || nonNegInt(log.rows) > 0) {
      if (!seen.has(log.agentId)) {
        seen.add(log.agentId)
        foundAgents.push(log.agentId)
      }
      const first = optTimestamp(log.first)
      if (first !== null && (logEarliest === null || first < logEarliest)) {
        logEarliest = first
      }
    }
  }
  const scan = status.scanning
  return {
    fromComputer: status.fromComputer === true,
    scanning: scan
      ? {
          files: nonNegInt(scan.files),
          bytes: nonNegInt(scan.bytes),
          doneFiles: nonNegInt(scan.doneFiles),
          doneBytes: nonNegInt(scan.doneBytes),
        }
      : null,
    recordSince: optTimestamp(status.recordSince),
    unavailable: status.unavailable === true,
    latestSyncedAt,
    foundAgents,
    logEarliest,
    hasLogError,
  }
}

function sanitizeDays(summary: UsageSummary): WireDayUsage[] {
  const days: WireDayUsage[] = []
  for (const row of (Array.isArray(summary.days) ? summary.days : []).slice(0, MAX_ARRAY_ITEMS)) {
    const r = row as DayUsage
    if (!isRealAgent(r.agentId)) continue
    const day = nonNegInt(r.day)
    days.push({ day, agentId: r.agentId, ...sanitizeParts(r) })
  }
  return days
}

function sanitizeSummary(summary: UsageSummary, knownProjects: Set<string>): WireUsageSummary {
  const days = sanitizeDays(summary)

  const clock: WireHourUsage[] = []
  for (const row of (Array.isArray(summary.clock) ? summary.clock : []).slice(0, MAX_ARRAY_ITEMS)) {
    const r = row as HourUsage
    if (!isRealAgent(r.agentId)) continue
    if (typeof r.hour !== 'number' || !Number.isInteger(r.hour) || r.hour < 0 || r.hour > 23) {
      continue
    }
    clock.push({ hour: r.hour, agentId: r.agentId, ...sanitizeParts(r) })
  }

  const models: WireModelUsage[] = []
  for (const row of (Array.isArray(summary.models) ? summary.models : []).slice(
    0,
    MAX_ARRAY_ITEMS,
  )) {
    const r = row as ModelUsage
    if (!isRealAgent(r.agentId)) continue
    models.push({ agentId: r.agentId, model: safeModelName(r.model), ...sanitizeParts(r) })
  }

  const projects: WireProjectUsage[] = []
  for (const row of (Array.isArray(summary.projects) ? summary.projects : []).slice(
    0,
    MAX_ARRAY_ITEMS,
  )) {
    const r = row as ProjectUsage
    if (!isRealAgent(r.agentId)) continue
    const scratch = r.scratch === true
    let project: string | null = null
    let name: string | null = null
    if (
      !scratch &&
      typeof r.project === 'string' &&
      r.project.length > 0 &&
      r.project.length <= MAX_PROJECT_CHARS &&
      !hasForbiddenChars(r.project)
    ) {
      project = r.project
      name = folderBasename(r.project)
      knownProjects.add(r.project)
    }
    projects.push({ agentId: r.agentId, project, name, scratch, ...sanitizeParts(r) })
  }

  const sources: Record<string, UsageSource> = {}
  if (isRecord(summary.sources)) {
    for (const [agentId, src] of Object.entries(summary.sources)) {
      if (isRealAgent(agentId) && (src === 'kettu' || src === 'log')) {
        sources[agentId] = src
      }
    }
  }

  const agents: string[] = []
  const seenAgents = new Set<string>()
  for (const id of Array.isArray(summary.agents) ? summary.agents : []) {
    if (isRealAgent(id) && !seenAgents.has(id)) {
      seenAgents.add(id)
      agents.push(id)
    }
  }

  const pricesAsOf =
    typeof summary.pricesAsOf === 'string' &&
    summary.pricesAsOf.length <= 32 &&
    !hasForbiddenChars(summary.pricesAsOf)
      ? summary.pricesAsOf
      : ''

  return {
    days,
    clock,
    models,
    projects,
    sources,
    first: optTimestamp(summary.first),
    agents,
    pricesAsOf,
  }
}

function sanitizeLimit(limit: PlanLimit): WirePlanLimit | null {
  const window = safeDisplayLabel(limit.window, 80)
  const label = safeDisplayLabel(limit.label, 80)
  if (!window || !label) return null
  if (limit.state !== 'ok' && limit.state !== 'warning' && limit.state !== 'reached') return null
  const usedPercent =
    typeof limit.usedPercent === 'number' &&
    Number.isFinite(limit.usedPercent) &&
    limit.usedPercent >= 0
      ? Math.min(100, limit.usedPercent)
      : null
  if (usedPercent === null) return null
  const rawAmt = limit.amount
  const unit = rawAmt ? safeDisplayLabel(rawAmt.unit, 40) : null
  const amount: WirePlanAmount | null =
    rawAmt &&
    unit &&
    typeof rawAmt.used === 'number' &&
    Number.isFinite(rawAmt.used) &&
    rawAmt.used >= 0 &&
    typeof rawAmt.total === 'number' &&
    Number.isFinite(rawAmt.total) &&
    rawAmt.total > 0
      ? { used: rawAmt.used, total: rawAmt.total, unit }
      : null
  const models = Array.isArray(limit.models)
    ? limit.models
        .map((m) => safeDisplayLabel(m, 80))
        .filter((m): m is string => m !== null)
        .slice(0, 32)
    : []
  const parts = windowParts(limit)
  const scope = parts.scope ? safeDisplayLabel(parts.scope, 80) : null
  return {
    window,
    label,
    state: limit.state,
    usedPercent,
    resetsAt: optTimestamp(limit.resetsAt),
    observedAt: nonNegInt(limit.observedAt),
    pool: null,
    ...(amount ? { amount } : {}),
    ...(models.length > 0 ? { models } : {}),
    ...(limit.extraUsage === true ? { extraUsage: true } : {}),
    ...(parts.kind ? { kind: parts.kind } : {}),
    ...(typeof parts.count === 'number' && Number.isSafeInteger(parts.count) && parts.count >= 0
      ? { count: parts.count }
      : {}),
    ...(scope ? { scope } : {}),
  }
}

function sanitizeBalances(raw: AgentStatus['balances'] | undefined): WirePlanBalance[] | undefined {
  if (!Array.isArray(raw) || raw.length === 0) return undefined
  const out: WirePlanBalance[] = []
  for (const b of raw.slice(0, 12)) {
    const label = safeDisplayLabel(b.label, 60)
    const currency = safeDisplayLabel(b.currency, 24)
    if (!label || !currency) continue
    if (typeof b.amount !== 'number' || !Number.isFinite(b.amount)) continue
    out.push({ label, amount: b.amount, currency })
  }
  return out.length > 0 ? out : undefined
}

/** Names each window's pool when the card splits into model pools, as the web popover does. */
function withPools(limits: WirePlanLimit[]): WirePlanLimit[] {
  const windows = limits.map((limit) => {
    const scoped = /^(seven_day|five_hour)_/.exec(limit.window)?.[1]
    return {
      limit,
      window: scoped ?? limit.window,
      model: scoped ? (windowParts(limit).scope ?? limit.label) : null,
    }
  })
  if (!groupPlanCardModelPools(windows)) return limits
  return windows.map(({ limit, model }) => ({ ...limit, pool: formatPlanPoolTitle(model ?? '') }))
}

function windowSortRank(window: string): number {
  if (window === 'five_hour' || window === 'rolling') return 0
  if (window === 'seven_day' || window === 'weekly') return 1
  if (window.startsWith('five_hour_')) return 2
  if (window.startsWith('seven_day_')) return 3
  if (window === 'monthly') return 4
  if (window === 'annual') return 5
  return 6
}

function sanitizeTier(status: AgentStatus): string | null {
  const account = status.account
  if (!account || account.kind !== 'account') return null
  const label = safeDisplayLabel(account.label, 60)
  const tier = safeDisplayLabel(account.tier, 24)
  if (label && tier) {
    return label.toLowerCase().includes(tier.toLowerCase()) ? label : `${label} ${tier}`
  }
  return label ?? tier ?? null
}

function sanitizeAgentLimits(status: AgentStatus): WirePlanCard[] {
  if (
    !isRealAgent(status.id) ||
    status.harnessId === 'fake-agent' ||
    status.disabled ||
    status.registered === false ||
    status.uninstalled
  ) {
    return []
  }

  const cards: WirePlanCard[] = []
  const agentName = safeDisplayLabel(status.name, 80) ?? status.id

  if (status.harnessId === 'opencode' && Array.isArray(status.providers)) {
    for (const provider of status.providers) {
      const rawLimits = provider.usage?.limits
      if (!Array.isArray(rawLimits) || rawLimits.length === 0) continue
      const limits = rawLimits
        .map(sanitizeLimit)
        .filter((item): item is WirePlanLimit => item !== null)
        .sort((a, b) => windowSortRank(a.window) - windowSortRank(b.window))
      if (limits.length === 0) continue
      const provId = safeDisplayLabel(provider.id, 64) ?? 'provider'
      const provName = safeDisplayLabel(provider.name, 80) ?? agentName
      const balances = sanitizeBalances(provider.usage?.balances)
      cards.push({
        id: `${status.id}:${provId}`,
        agentId: status.id,
        harnessId: status.harnessId,
        agentName,
        name: provName,
        tier: null,
        limits,
        ...(balances ? { balances } : {}),
      })
    }
    if (cards.length > 0) return cards
  }

  const rawLimits = Array.isArray(status.limits) ? status.limits : []
  const limits = rawLimits
    .map(sanitizeLimit)
    .filter((item): item is WirePlanLimit => item !== null)
    .sort((a, b) => windowSortRank(a.window) - windowSortRank(b.window))
  const balances = sanitizeBalances(status.balances)
  if (limits.length > 0 || (balances && balances.length > 0)) {
    cards.push({
      id: status.id,
      agentId: status.id,
      harnessId: status.harnessId,
      agentName,
      name: agentName,
      tier: sanitizeTier(status),
      limits: withPools(limits),
      ...(balances ? { balances } : {}),
    })
  }
  return cards
}

function dayOf(at: number): number {
  const date = new Date(at)
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime()
}

function addDays(day: number, n: number): number {
  const date = new Date(day)
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + n).getTime()
}

function weekStartOf(day: number, firstDay: number): number {
  return addDays(day, -((new Date(day).getDay() - firstDay + 7) % 7))
}

function heatmapRange(today: number, firstDay: number): DayRange {
  return {
    from: addDays(weekStartOf(today, firstDay), -(HEATMAP_WEEKS - 1) * 7),
    to: addDays(today, 1),
  }
}

function rangeOf(
  kind: RangeKind,
  today: number,
  first: number | null,
  custom?: { from: number; to: number },
): DayRange {
  if (kind === 'custom' && custom) {
    return { from: dayOf(custom.from), to: addDays(dayOf(custom.to), 1) }
  }
  const to = addDays(today, 1)
  if (kind === 'all') {
    const earliestAllowed = addDays(today, -(MAX_USAGE_DAYS - 1))
    const rawFrom = first === null ? today : Math.min(dayOf(first), today)
    return { from: Math.max(rawFrom, earliestAllowed), to }
  }
  return { from: addDays(today, 1 - Number(kind)), to }
}

function isOneLocalDay(span: DayRange): boolean {
  return dayOf(span.from) === span.from && addDays(span.from, 1) === span.to
}

function dayStarts(span: DayRange): number[] {
  const starts: number[] = []
  for (
    let day = span.from;
    day < span.to && starts.length < MAX_USAGE_DAYS;
    day = addDays(day, 1)
  ) {
    starts.push(day)
  }
  starts.push(span.to)
  return starts
}

function hourStarts(range: DayRange): number[] {
  const date = new Date(range.from)
  const starts = [range.from]
  let last = range.from
  for (let hour = 1; last < range.to; hour++) {
    const local = new Date(date.getFullYear(), date.getMonth(), date.getDate(), hour).getTime()
    const next = Math.min(local, range.to)
    for (; next - last > HOUR_MS; last += HOUR_MS) starts.push(last + HOUR_MS)
    if (next > last) {
      starts.push(next)
      last = next
    }
  }
  return starts
}

function comparison(
  kind: RangeKind,
  range: DayRange,
  today: number,
  now: number,
): { kind: 'before' | 'sameTime' | 'since'; from: number; to: number } {
  if (kind === '365' || kind === 'all') {
    return { kind: 'since', from: range.from, to: range.to }
  }
  if (kind === '1') {
    const from = addDays(today, -1)
    const at = new Date(now)
    const same = new Date(
      at.getFullYear(),
      at.getMonth(),
      at.getDate() - 1,
      at.getHours(),
      at.getMinutes(),
    ).getTime()
    const to = Math.ceil((same + 1) / QUARTER_MS) * QUARTER_MS
    return {
      kind: 'sameTime',
      from,
      to: Math.min(today, Math.max(from + QUARTER_MS, to)),
    }
  }
  const days = Math.max(1, dayStarts(range).length - 1)
  if (kind === 'custom' && days > 365) {
    return { kind: 'since', from: range.from, to: range.to }
  }
  return { kind: 'before', from: addDays(range.from, -days), to: range.from }
}

function quarterOffset(at: number): number {
  const raw = -new Date(at).getTimezoneOffset()
  const snapped = Math.round(raw / 15) * 15
  return Math.max(-720, Math.min(840, snapped))
}

function clockZones(from: number, to: number): ClockZone[] {
  const zones: ClockZone[] = [
    { from: Math.floor(from / QUARTER_MS) * QUARTER_MS, offset: quarterOffset(from) },
  ]
  let at = from
  while (at < to && zones.length < 256) {
    const next = Math.min(at + DAY_MS, to)
    const current = zones[zones.length - 1]!.offset
    if (quarterOffset(next) !== current) {
      let low = Math.floor(at / QUARTER_MS)
      let high = Math.ceil(next / QUARTER_MS)
      while (high - low > 1) {
        const middle = Math.floor((low + high) / 2)
        if (quarterOffset(middle * QUARTER_MS) === current) low = middle
        else high = middle
      }
      const changeAt = high * QUARTER_MS
      if (changeAt > zones[zones.length - 1]!.from) {
        zones.push({ from: changeAt, offset: quarterOffset(changeAt) })
      }
    }
    at = next
  }
  return zones
}

function summaryParams(
  span: DayRange,
  scope: UsageScope,
  boundaries: number[],
  clockRange: DayRange | null,
  model: string | undefined,
  project: string | undefined,
) {
  const clock: ClockRequest | undefined = clockRange
    ? {
        from: clockRange.from,
        to: clockRange.to,
        zones: clockZones(clockRange.from, clockRange.to),
      }
    : undefined
  return {
    dayStarts: boundaries,
    from: span.from,
    to: span.to,
    scope,
    ...(clock ? { clock } : {}),
    ...(model !== undefined ? { model } : {}),
    ...(project !== undefined ? { project } : {}),
  }
}

const EMPTY_EXTERNAL_QUOTAS: ExternalQuotaSnapshot = {
  sources: [],
  cards: [],
  updatedAt: 0,
}

function isUnsupportedMethodError(error: unknown): boolean {
  const message =
    error instanceof Error
      ? error.message
      : typeof error === 'string'
        ? error
        : isRecord(error) && typeof error.message === 'string'
          ? error.message
          : ''
  return /unknown method|not implemented|method not found|unsupported/i.test(message)
}

function sanitizeProvenance(items: readonly MergedQuotaProvenance[]): WireQuotaProvenance[] {
  const out: WireQuotaProvenance[] = []
  for (const item of items.slice(0, 16)) {
    const title = safeDisplayLabel(item.title, 80)
    const sourceKey = safeDisplayLabel(item.sourceKey, 160)
    if (!title || !sourceKey) continue
    out.push({
      kind: item.kind,
      sourceKey,
      title,
      observedAt: optTimestamp(item.observedAt),
      winner: item.winner === true,
    })
  }
  return out
}

function sanitizeExternalSource(raw: ExternalQuotaSourceRef): WireExternalQuotaSource | null {
  if (!isRecord(raw)) return null
  if (raw.kind !== 'plugin' && raw.kind !== 'provider') return null
  if (typeof raw.sourceKey !== 'string' || !SOURCE_KEY_RE.test(raw.sourceKey)) return null
  const id = safeDisplayLabel(raw.id, 96)
  const title = safeDisplayLabel(raw.title, 120)
  if (!id || !title) return null
  const state: ExternalQuotaSourceState =
    typeof raw.state === 'string' && EXTERNAL_SOURCE_STATES.has(raw.state)
      ? (raw.state as ExternalQuotaSourceState)
      : 'error'
  const pluginId = raw.pluginId ? safeDisplayLabel(raw.pluginId, 120) : null
  const providerId = raw.providerId ? safeDisplayLabel(raw.providerId, 80) : null
  const description = raw.description ? safeDisplayLabel(raw.description, 200) : null
  const minRefreshSeconds =
    typeof raw.minRefreshSeconds === 'number' &&
    Number.isSafeInteger(raw.minRefreshSeconds) &&
    raw.minRefreshSeconds > 0
      ? raw.minRefreshSeconds
      : 60
  return {
    sourceKey: raw.sourceKey,
    kind: raw.kind,
    id,
    ...(pluginId ? { pluginId } : {}),
    ...(providerId ? { providerId } : {}),
    title,
    ...(description ? { description } : {}),
    state,
    readAt: optTimestamp(raw.readAt),
    hasError: typeof raw.error === 'string' && raw.error.trim().length > 0,
    minRefreshSeconds,
  }
}

function sanitizeExternalCard(
  raw: ExternalQuotaCard,
  provenance: readonly MergedQuotaProvenance[],
): WireExternalQuotaCard | null {
  if (!isRecord(raw)) return null
  if (typeof raw.sourceKey !== 'string' || !SOURCE_KEY_RE.test(raw.sourceKey)) return null
  const key = safeDisplayLabel(raw.key, 200)
  const id = safeDisplayLabel(raw.id, 96)
  const title = safeDisplayLabel(raw.title, 120)
  const sourceTitle = safeDisplayLabel(raw.sourceTitle, 120)
  if (!key || !id || !title || !sourceTitle) return null
  const limits = (Array.isArray(raw.limits) ? raw.limits : [])
    .map(sanitizeLimit)
    .filter((item): item is WirePlanLimit => item !== null)
    .sort((a, b) => windowSortRank(a.window) - windowSortRank(b.window))
  const balances = sanitizeBalances(raw.balances) ?? []
  const state: 'ready' | 'stale' | 'error' =
    raw.state === 'ready' || raw.state === 'stale' || raw.state === 'error' ? raw.state : 'ready'
  const brand = raw.brand ? safeDisplayLabel(raw.brand, 32) : null
  const tier = raw.tier ? safeDisplayLabel(raw.tier, 48) : null
  const pooledCount =
    raw.pooled &&
    typeof raw.pooled.count === 'number' &&
    Number.isSafeInteger(raw.pooled.count) &&
    raw.pooled.count >= 2
      ? raw.pooled.count
      : null
  const providerId = raw.route?.providerId ? safeDisplayLabel(raw.route.providerId, 80) : null
  return {
    key,
    id,
    sourceKey: raw.sourceKey,
    sourceKind: raw.sourceKind,
    sourceTitle,
    title,
    brand,
    tier,
    pooledCount,
    limits: withPools(limits),
    balances,
    state,
    hasError: typeof raw.error === 'string' && raw.error.trim().length > 0,
    observedAt: nonNegInt(raw.observedAt),
    activeRoute: raw.route?.active === true,
    ...(providerId ? { providerId } : {}),
    provenance: sanitizeProvenance(provenance),
  }
}

function buildReconciledQuotas(
  rawAgents: readonly AgentStatus[],
  rawExternal: ExternalQuotaSnapshot | null,
): {
  limits: WirePlanCard[]
  externalQuotas: WireExternalQuotas
  agentNames: Record<string, string>
} {
  const agentNames: Record<string, string> = {}
  const limits: WirePlanCard[] = []
  const nativeInputs: NativeDedupCardInput[] = []

  for (const agent of rawAgents) {
    if (isRealAgent(agent.id)) {
      const display = safeDisplayLabel(agent.name, 80)
      if (display) agentNames[agent.id] = display
    }
    const cards = sanitizeAgentLimits(agent)
    limits.push(...cards)
    if (
      cards.length > 0 &&
      agent.account?.kind === 'account' &&
      typeof agent.account.email === 'string'
    ) {
      const rawLimits = Array.isArray(agent.limits) ? agent.limits : []
      const readAt = rawLimits.reduce<number | null>(
        (max, l) =>
          typeof l.observedAt === 'number' && l.observedAt > 0
            ? max === null
              ? l.observedAt
              : Math.max(max, l.observedAt)
            : max,
        null,
      )
      for (const card of cards) {
        if (card.id !== agent.id) continue
        nativeInputs.push({
          key: card.id,
          harnessId: agent.harnessId,
          name: card.name,
          email: agent.account.email,
          hostId: null,
          limits: rawLimits,
          balances: agent.balances,
          readAt,
        })
      }
    }
  }

  const ext = rawExternal && isRecord(rawExternal) ? rawExternal : EMPTY_EXTERNAL_QUOTAS
  const rawSources = Array.isArray(ext.sources) ? ext.sources : []
  const rawCards = Array.isArray(ext.cards) ? ext.cards : []

  const reconciled = reconcileExternalQuotas({
    nativeCards: nativeInputs,
    externalSources: rawSources.map((source) => ({ hostId: null, source })),
    externalCards: rawCards.map((card) => ({ hostId: null, card })),
  })

  for (const card of limits) {
    const overlay = reconciled.nativeOverlays.get(card.id)
    if (!overlay) continue
    const mergedLimits = overlay.limits
      .map(sanitizeLimit)
      .filter((item): item is WirePlanLimit => item !== null)
      .sort((a, b) => windowSortRank(a.window) - windowSortRank(b.window))
    if (mergedLimits.length > 0) {
      card.limits = withPools(mergedLimits)
    }
    if ((!card.balances || card.balances.length === 0) && overlay.balances.length > 0) {
      const mergedBalances = sanitizeBalances(overlay.balances)
      if (mergedBalances) card.balances = mergedBalances
    }
    const prov = sanitizeProvenance(overlay.provenance)
    if (prov.length > 0) card.provenance = prov
    if (overlay.mergedExternalCount > 0) card.mergedExternalCount = overlay.mergedExternalCount
  }

  const groups: WireExternalQuotaGroup[] = []
  for (const group of reconciled.groups) {
    const source = sanitizeExternalSource(group.source)
    if (!source || source.state === 'disabled') continue
    const cards: WireExternalQuotaCard[] = []
    const inRing = new Set(selectDenoisedExternalCards(group.cards.map(({ card }) => card)))
    for (const entry of group.cards) {
      const wire = sanitizeExternalCard(entry.card, entry.provenance)
      if (wire) cards.push(inRing.has(entry.card) ? wire : { ...wire, skipInRing: true })
    }
    groups.push({
      source,
      cards,
      mergedCount: nonNegInt(group.mergedCount),
      hiddenBecauseAllMerged: group.hiddenBecauseAllMerged === true,
    })
  }

  return {
    limits,
    externalQuotas: {
      groups,
      hiddenMergedCount: reconciled.hiddenMergedSources.length,
      totalMergedCount: nonNegInt(reconciled.totalMergedCount),
      updatedAt: nonNegInt(ext.updatedAt),
    },
    agentNames,
  }
}

const DEFAULT_QUOTA_PREFS: WireUsageQuotaPrefs = {
  quotaSort: 'risk',
  cardOrder: [],
  ringSources: [],
  collapsedSources: [],
}

function cloneQuotaPrefs(prefs: WireUsageQuotaPrefs): WireUsageQuotaPrefs {
  return {
    quotaSort: prefs.quotaSort,
    cardOrder: [...prefs.cardOrder],
    ringSources: [...prefs.ringSources],
    collapsedSources: [...prefs.collapsedSources],
  }
}

function sanitizeCardOrder(raw: unknown): string[] {
  if (!Array.isArray(raw)) return []
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (out.length >= MAX_CARD_ORDER_ITEMS) break
    if (typeof item !== 'string') continue
    const trimmed = item.trim()
    if (!trimmed || trimmed.length > MAX_CARD_KEY_CHARS || hasForbiddenChars(trimmed)) continue
    if (seen.has(trimmed)) continue
    seen.add(trimmed)
    out.push(trimmed)
  }
  return out
}

function sanitizeSourceKeys(raw: unknown): string[] {
  if (!Array.isArray(raw)) return []
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (out.length >= MAX_SOURCE_PREF_ITEMS) break
    if (typeof item !== 'string' || !SOURCE_KEY_RE.test(item)) continue
    if (seen.has(item)) continue
    seen.add(item)
    out.push(item)
  }
  return out
}

function parseStrictCardOrder(raw: unknown): string[] {
  if (!Array.isArray(raw) || raw.length > MAX_CARD_ORDER_ITEMS) {
    throw new PreviewError('invalid_request')
  }
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (typeof item !== 'string') throw new PreviewError('invalid_request')
    const trimmed = item.trim()
    if (!trimmed || trimmed.length > MAX_CARD_KEY_CHARS || hasForbiddenChars(trimmed)) {
      throw new PreviewError('invalid_request')
    }
    if (!seen.has(trimmed)) {
      seen.add(trimmed)
      out.push(trimmed)
    }
  }
  return out
}

function parseStrictSourceKeys(raw: unknown): string[] {
  if (!Array.isArray(raw) || raw.length > MAX_SOURCE_PREF_ITEMS) {
    throw new PreviewError('invalid_request')
  }
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (typeof item !== 'string' || !SOURCE_KEY_RE.test(item)) {
      throw new PreviewError('invalid_request')
    }
    if (!seen.has(item)) {
      seen.add(item)
      out.push(item)
    }
  }
  return out
}

function resolvePrefsPath(profile: string): string | null {
  if (typeof profile !== 'string' || !profile.trim() || !isAbsolutePath(profile, platform)) {
    return null
  }
  const filePath = join(profile, USAGE_QUOTA_PREFS_FILE)
  return isInside(filePath, profile, platform) ? filePath : null
}

async function readQuotaPrefsFile(profile: string): Promise<WireUsageQuotaPrefs> {
  const filePath = resolvePrefsPath(profile)
  if (!filePath) return cloneQuotaPrefs(DEFAULT_QUOTA_PREFS)
  try {
    const info = await lstat(filePath)
    if (
      !info.isFile() ||
      info.isSymbolicLink() ||
      info.nlink > 1 ||
      info.size > MAX_PREFS_FILE_BYTES
    ) {
      return cloneQuotaPrefs(DEFAULT_QUOTA_PREFS)
    }
    const raw = await readFile(filePath, 'utf8')
    const parsed = JSON.parse(raw) as unknown
    if (!isRecord(parsed) || parsed.version !== 1) return cloneQuotaPrefs(DEFAULT_QUOTA_PREFS)
    return {
      quotaSort: isQuotaSortMode(parsed.quotaSort) ? parsed.quotaSort : 'risk',
      cardOrder: sanitizeCardOrder(parsed.cardOrder),
      ringSources: sanitizeSourceKeys(parsed.ringSources),
      collapsedSources: sanitizeSourceKeys(parsed.collapsedSources),
    }
  } catch {
    return cloneQuotaPrefs(DEFAULT_QUOTA_PREFS)
  }
}

async function writeQuotaPrefsFile(profile: string, prefs: WireUsageQuotaPrefs): Promise<void> {
  const filePath = resolvePrefsPath(profile)
  if (!filePath) return
  await mkdir(dirname(filePath), { recursive: true })
  try {
    const info = await lstat(filePath)
    if (!info.isFile() || info.isSymbolicLink() || info.nlink > 1) {
      throw new PreviewError('operation_restricted')
    }
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    if (code !== 'ENOENT') throw error
  }
  const payload = JSON.stringify({ version: 1, ...prefs }, null, 2) + '\n'
  const tmpPath = `${filePath}.${randomUUID()}.tmp`
  let handle: Awaited<ReturnType<typeof open>> | null = null
  try {
    handle = await open(tmpPath, 'wx', 0o600)
    await handle.writeFile(payload, 'utf8')
    await handle.sync()
    await handle.close()
    handle = null
    await rename(tmpPath, filePath)
  } catch (error) {
    if (handle) await handle.close().catch(() => {})
    await unlink(tmpPath).catch(() => {})
    throw error
  }
}

export class UsageService {
  private readonly knownProjects = new Set<string>()
  private cachedPrefs: WireUsageQuotaPrefs | null = null
  private closing = false

  constructor(private readonly ctx: ServiceContext) {}

  private async readQuotaPrefs(): Promise<WireUsageQuotaPrefs> {
    if (!this.cachedPrefs) {
      this.cachedPrefs = await readQuotaPrefsFile(this.ctx.profile)
    }
    return cloneQuotaPrefs(this.cachedPrefs)
  }

  private async saveQuotaPrefs(prefs: WireUsageQuotaPrefs): Promise<WireUsageQuotaPrefs> {
    await writeQuotaPrefsFile(this.ctx.profile, prefs)
    this.cachedPrefs = cloneQuotaPrefs(prefs)
    return cloneQuotaPrefs(prefs)
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    const { action } = data
    if (typeof action !== 'string') throw new PreviewError('invalid_request')

    if (action === 'status') {
      for (const key of Object.keys(data)) {
        if (!STATUS_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      return { action: 'status' }
    }

    if (action === 'limits') {
      for (const key of Object.keys(data)) {
        if (!LIMITS_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      let refresh: boolean | undefined
      if (data.refresh !== undefined) {
        if (typeof data.refresh !== 'boolean') throw new PreviewError('invalid_request')
        refresh = data.refresh
      }
      let agentId: string | undefined
      if (data.agentId !== undefined) {
        if (!isRealAgent(data.agentId)) throw new PreviewError('invalid_request')
        agentId = data.agentId
      }
      return { action: 'limits', refresh, agentId }
    }

    if (action === 'externalQuotas') {
      for (const key of Object.keys(data)) {
        if (!EXTERNAL_QUOTAS_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      return { action: 'externalQuotas' }
    }

    if (action === 'refreshExternalQuotas') {
      for (const key of Object.keys(data)) {
        if (!REFRESH_EXTERNAL_QUOTAS_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      let sourceKey: string | undefined
      if (data.sourceKey !== undefined) {
        if (typeof data.sourceKey !== 'string' || !SOURCE_KEY_RE.test(data.sourceKey)) {
          throw new PreviewError('invalid_request')
        }
        sourceKey = data.sourceKey
      }
      let force: boolean | undefined
      if (data.force !== undefined) {
        if (typeof data.force !== 'boolean') throw new PreviewError('invalid_request')
        force = data.force
      }
      return {
        action: 'refreshExternalQuotas',
        ...(sourceKey ? { sourceKey } : {}),
        ...(force !== undefined ? { force } : {}),
      }
    }

    if (action === 'saveQuotaPrefs') {
      for (const key of Object.keys(data)) {
        if (!SAVE_QUOTA_PREFS_KEYS.has(key)) throw new PreviewError('unexpected_field')
      }
      if (!isQuotaSortMode(data.quotaSort)) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'saveQuotaPrefs',
        prefs: {
          quotaSort: data.quotaSort,
          cardOrder: parseStrictCardOrder(data.cardOrder),
          ringSources: parseStrictSourceKeys(data.ringSources),
          collapsedSources: parseStrictSourceKeys(data.collapsedSources),
        },
      }
    }

    if (action !== 'load' && action !== 'sync') {
      throw new PreviewError('unsupported_op')
    }

    for (const key of Object.keys(data)) {
      if (!LOAD_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }

    if (typeof data.range !== 'string' || !RANGE_KINDS.has(data.range as RangeKind)) {
      throw new PreviewError('invalid_request')
    }
    const range = data.range as RangeKind

    let from: number | undefined
    let to: number | undefined
    if (range === 'custom') {
      if (
        typeof data.from !== 'number' ||
        !Number.isSafeInteger(data.from) ||
        data.from < 0 ||
        typeof data.to !== 'number' ||
        !Number.isSafeInteger(data.to) ||
        data.to < 0
      ) {
        throw new PreviewError('invalid_request')
      }
      const fromDay = dayOf(data.from)
      const toDay = dayOf(data.to)
      const today = dayOf(Date.now())
      if (fromDay > toDay || toDay > addDays(today, 1)) {
        throw new PreviewError('invalid_request')
      }
      const dayCount = Math.round((addDays(toDay, 1) - fromDay) / DAY_MS)
      if (dayCount < 1 || dayCount > MAX_USAGE_DAYS) {
        throw new PreviewError('invalid_request')
      }
      from = fromDay
      to = toDay
    } else if (data.from !== undefined || data.to !== undefined) {
      throw new PreviewError('unexpected_field')
    }

    let scope: UsageScope = 'computer'
    if (data.scope !== undefined) {
      if (data.scope !== 'computer' && data.scope !== 'kettu') {
        throw new PreviewError('invalid_request')
      }
      scope = data.scope
    }

    let model: string | undefined
    if (data.model !== undefined) {
      if (
        typeof data.model !== 'string' ||
        data.model.length > MAX_MODEL_CHARS ||
        hasForbiddenChars(data.model)
      ) {
        throw new PreviewError('invalid_request')
      }
      model = data.model
    }

    let project: string | undefined
    if (data.project !== undefined) {
      if (
        typeof data.project !== 'string' ||
        data.project.length > MAX_PROJECT_CHARS ||
        hasForbiddenChars(data.project)
      ) {
        throw new PreviewError('invalid_request')
      }
      if (data.project === '' || this.knownProjects.has(data.project)) {
        project = data.project
      } else {
        try {
          project = this.ctx.project(data.project)
        } catch (error) {
          throw new PreviewError(toSafeErrorCode(error, 'project_unavailable'))
        }
      }
    }

    let firstDay = 1
    if (data.firstDay !== undefined) {
      if (
        typeof data.firstDay !== 'number' ||
        !Number.isSafeInteger(data.firstDay) ||
        data.firstDay < 0 ||
        data.firstDay > 6
      ) {
        throw new PreviewError('invalid_request')
      }
      firstDay = data.firstDay
    }

    return {
      action,
      range,
      ...(from !== undefined ? { from } : {}),
      ...(to !== undefined ? { to } : {}),
      scope,
      model,
      project,
      firstDay,
    }
  }

  private async fetchExternalQuotas(refresh?: {
    sourceKey?: string
    force?: boolean
  }): Promise<ExternalQuotaSnapshot> {
    try {
      if (refresh) {
        const params =
          refresh.sourceKey !== undefined || refresh.force !== undefined
            ? {
                ...(refresh.sourceKey !== undefined ? { sourceKey: refresh.sourceKey } : {}),
                ...(refresh.force !== undefined ? { force: refresh.force } : {}),
              }
            : undefined
        return await this.ctx.port.request('usage.refreshExternalQuotas', params)
      }
      return await this.ctx.port.request('usage.externalQuotas', undefined)
    } catch (error) {
      if (isUnsupportedMethodError(error)) return EMPTY_EXTERNAL_QUOTAS
      throw error
    }
  }

  private async loadSnapshot(req: ParsedLoadRequest): Promise<WireUsageSnapshot> {
    const now = Date.now()
    const today = dayOf(now)
    const heat = heatmapRange(today, req.firstDay)

    const [rawStatus, rawAgents, rawExternal, quotaPrefs] = await Promise.all([
      this.ctx.port.request('usage.status', undefined),
      this.ctx.port.request('agents.list', undefined),
      this.fetchExternalQuotas().catch(() => EMPTY_EXTERNAL_QUOTAS),
      this.readQuotaPrefs(),
    ])

    const status = sanitizeStatus(rawStatus)
    const { limits, externalQuotas, agentNames } = buildReconciledQuotas(rawAgents, rawExternal)
    const customRange =
      req.range === 'custom' && req.from !== undefined && req.to !== undefined
        ? { from: req.from, to: req.to }
        : undefined

    let first: number | null = null
    for (let pass = 0; pass < 2; pass++) {
      const range = rangeOf(req.range, today, first, customRange)
      const cmp = comparison(req.range, range, today, now)
      const earliestAllowed = addDays(today, -(MAX_USAGE_DAYS - 1))
      const spanFrom = Math.max(
        earliestAllowed,
        Math.min(range.from, heat.from, cmp.kind === 'before' ? cmp.from : range.from),
      )
      const spanTo = Math.max(range.to, heat.to)
      const starts = dayStarts({ from: spanFrom, to: spanTo })
      const hourly =
        req.range === '1' || (req.range === 'custom' && isOneLocalDay(range))
          ? hourStarts(range)
          : null
      const clockRange = hourly ? { from: addDays(range.to, -CLOCK_DAYS), to: range.to } : range
      const sameTimeSpan = cmp.kind === 'sameTime' ? { from: cmp.from, to: cmp.to } : null

      // The overview always includes all agents and sources, even during drill-down.
      // The regular heatmap already covers these days for an unfiltered request.
      const recentStarts = starts.slice(-31)
      const filtered =
        req.scope !== 'computer' || req.model !== undefined || req.project !== undefined
      const [rawSummary, rawHours, rawSameTime, recent] = await Promise.all([
        this.ctx.port.request(
          'usage.summary',
          summaryParams(range, req.scope, starts, clockRange, req.model, req.project),
        ),
        hourly
          ? this.ctx.port.request(
              'usage.summary',
              summaryParams(range, req.scope, hourly, null, req.model, req.project),
            )
          : Promise.resolve(null),
        sameTimeSpan
          ? this.ctx.port.request(
              'usage.summary',
              summaryParams(
                sameTimeSpan,
                req.scope,
                [sameTimeSpan.from, sameTimeSpan.to],
                null,
                req.model,
                req.project,
              ),
            )
          : Promise.resolve(null),
        filtered
          ? this.ctx.port.request(
              'usage.summary',
              summaryParams(
                { from: recentStarts[0], to: spanTo },
                'computer',
                recentStarts,
                null,
                undefined,
                undefined,
              ),
            )
          : Promise.resolve(null),
      ])

      const summary = sanitizeSummary(rawSummary, this.knownProjects)
      if (pass === 0 && rangeOf(req.range, today, summary.first, customRange).from !== range.from) {
        first = summary.first
        continue
      }

      const hoursSummary = rawHours ? sanitizeSummary(rawHours, this.knownProjects) : null
      const sameTimeSummary = rawSameTime ? sanitizeSummary(rawSameTime, this.knownProjects) : null
      const reportedAgents = new Set(limits.map((card) => card.agentId))
      const unreportedAgents: string[] = []
      for (const agent of rawAgents) {
        if (
          !isRealAgent(agent.id) ||
          agent.disabled ||
          agent.registered === false ||
          agent.uninstalled ||
          reportedAgents.has(agent.id) ||
          !summary.agents.includes(agent.id)
        ) {
          continue
        }
        const perRequest = agent.account?.kind === 'api_key' || agent.account?.kind === 'gateway'
        if (perRequest || agent.capabilities?.reports === false) {
          unreportedAgents.push(agent.id)
        }
      }

      return {
        action: req.action,
        generatedAt: now,
        today,
        range: req.range,
        scope: req.scope,
        rangeFrom: range.from,
        rangeTo: range.to,
        clockFrom: clockRange.from,
        clockTo: clockRange.to,
        compareKind: cmp.kind,
        compareFrom: cmp.from,
        compareTo: cmp.to,
        starts,
        hourStarts: hourly,
        summary,
        ...(recent ? { recentDays: sanitizeDays(recent) } : {}),
        hoursSummary,
        sameTimeSummary,
        status,
        limits,
        externalQuotas,
        quotaPrefs,
        unreportedAgents,
        agentNames,
      }
    }

    throw new PreviewError('request_failed')
  }

  private async loadExternalQuotas(refresh?: { sourceKey?: string; force?: boolean }): Promise<{
    action: 'externalQuotas'
    limits: WirePlanCard[]
    externalQuotas: WireExternalQuotas
    quotaPrefs: WireUsageQuotaPrefs
    agentNames: Record<string, string>
  }> {
    const [rawAgents, rawExternal, quotaPrefs] = await Promise.all([
      this.ctx.port.request('agents.list', undefined),
      this.fetchExternalQuotas(refresh),
      this.readQuotaPrefs(),
    ])
    const { limits, externalQuotas, agentNames } = buildReconciledQuotas(rawAgents, rawExternal)
    return { action: 'externalQuotas', limits, externalQuotas, quotaPrefs, agentNames }
  }

  private async loadLimits(req: ParsedLimitsRequest): Promise<{
    action: 'limits'
    limits: WirePlanCard[]
    externalQuotas: WireExternalQuotas
    quotaPrefs: WireUsageQuotaPrefs
    agentNames: Record<string, string>
  }> {
    const [rawAgents, rawExternal, quotaPrefs] = await Promise.all([
      this.ctx.port.request('agents.list', undefined),
      this.fetchExternalQuotas(req.refresh && !req.agentId ? { force: true } : undefined).catch(
        () => EMPTY_EXTERNAL_QUOTAS,
      ),
      this.readQuotaPrefs(),
    ])
    const { limits, externalQuotas, agentNames } = buildReconciledQuotas(rawAgents, rawExternal)
    if (req.refresh) {
      for (const agent of rawAgents) {
        if (
          !isRealAgent(agent.id) ||
          agent.disabled ||
          agent.registered === false ||
          agent.uninstalled ||
          agent.signIn === 'required'
        ) {
          continue
        }
        if (req.agentId && agent.id !== req.agentId) continue
        const canRefresh =
          agent.state === 'ready' ||
          (agent.state === 'available' &&
            (agent.harnessId === 'antigravity' ||
              !req.agentId ||
              agent.limits.length > 0 ||
              agent.capabilities?.reports === true ||
              agent.providers !== undefined))
        if (!canRefresh) continue
        if (
          !req.agentId &&
          agent.limits.length === 0 &&
          !agent.capabilities?.reports &&
          agent.providers === undefined
        ) {
          continue
        }
        void this.ctx.port.request('agents.refreshLimits', { agentId: agent.id }).catch(() => {})
      }
    }
    return { action: 'limits', limits, externalQuotas, quotaPrefs, agentNames }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)
    try {
      if (req.action === 'status') {
        const status = await this.ctx.port.request('usage.status', undefined)
        return { action: 'status', status: sanitizeStatus(status) }
      }
      if (req.action === 'limits') {
        return await this.loadLimits(req)
      }
      if (req.action === 'externalQuotas') {
        return await this.loadExternalQuotas()
      }
      if (req.action === 'refreshExternalQuotas') {
        return await this.loadExternalQuotas({ sourceKey: req.sourceKey, force: req.force })
      }
      if (req.action === 'saveQuotaPrefs') {
        const quotaPrefs = await this.saveQuotaPrefs(req.prefs)
        return { action: 'saveQuotaPrefs', quotaPrefs }
      }
      if (req.action === 'sync') {
        await this.ctx.port.request('usage.sync', undefined)
      }
      return await this.loadSnapshot(req)
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'usage.changed') {
      this.ctx.emit(0, { event: 'changed' })
      return
    }
    if (event.type === 'usage.externalQuotasChanged') {
      this.ctx.emit(0, { event: 'externalQuotasChanged' })
      return
    }
    if (event.type === 'usage.status') {
      this.ctx.emit(0, { event: 'status', status: sanitizeStatus(event.status) })
      return
    }
    if (event.type === 'agent.status' && isRealAgent(event.status.id)) {
      const name = safeDisplayLabel(event.status.name, 80)
      const cards = sanitizeAgentLimits(event.status)
      this.ctx.emit(0, {
        event: 'limits',
        agentId: event.status.id,
        ...(name ? { name } : {}),
        cards,
      })
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.knownProjects.clear()
  }
}
