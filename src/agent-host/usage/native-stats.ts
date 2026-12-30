// Native host-kernel bridge for usage statistics: pricing catalog, model normalization,
// row deduplication, cross-instance log directory canonicalization and discovery,
// ownership attribution, local SQLite log readers, and the usage database.
// All host runtimes invoke the Rust N-API module directly without a JavaScript fallback.

import type { Platform } from '@shared/platform'
import type { AgentId, TokenTotals, TurnModelUsage, TurnUsage } from '@shared/thread'
import type {
  ClockRequest,
  DayUsage,
  HourUsage,
  ModelUsage,
  ProjectUsage,
  TokenParts,
  UsageScope,
  UsageSource,
  UsageTotal,
} from '@shared/usage'
import { hostKernel } from '../native-kernel'
import type {
  BucketPage,
  BucketQuery,
  DbSummary,
  DbSummaryFilter,
  SourceMap,
  SourceStats,
  UsageDbStatus,
} from './db'
import type { FileCursor, ModelPrice, SessionTotals, UsageRow } from './model'
import type {
  NativeAntigravityTranscriptStep,
  NativeSessionTotals,
  NativeUsageRow,
} from './native-records'
import type { RecordedTurn } from './record'

export interface NativeModelPrice {
  input: number
  output: number
  cacheRead: number
  cacheWrite: number
  cacheWriteHour?: number
}

export interface NativeRowCostInput {
  model: string
  input: number
  output: number
  reasoning: number | null
  cacheRead: number
  cacheWrite: number
  cacheWriteHour: number
  cost: number | null
}

export interface NativeRowCostEstimate {
  costUsd: number | null
  fromPriceList: boolean
}

export interface NativeTokenTotalsInput {
  total?: number | null
  input: number
  output: number
  thought: number | null
  cacheRead: number | null
  cacheWrite: number | null
}

export interface NativeModelTokensInput {
  model: string
  tokens: NativeTokenTotalsInput
}

export interface NativeRecordedTurn {
  sessionId: string
  acpSessionId: string
  agentId: string
  project: string | null
  turnEntryId: string
  at: number
  tokens: NativeTokenTotalsInput | null
  models: NativeModelTokensInput[]
  model: string | null
}

export interface NativeTurnModelUsage {
  model: string
  input: number
  output: number
  reasoning: number | null
  cacheRead: number
  cacheWrite: number
  costUsd: number | null
}

export interface NativeTurnUsage {
  models: NativeTurnModelUsage[]
  costUsd: number | null
  partialCost: boolean | null
  subscription: boolean | null
  pricesAsOf: string | null
}

export interface NativeReaderLocationInput {
  agentId: string
  locations: string[]
}

export interface NativeDedupeResult {
  sharedWith: Record<string, string>
  canonicalKeys: Record<string, string[]>
}

export interface NativeSourceStatsInput {
  agentId: string
  source: string
  rows?: number
}

export interface NativeLogStateEntry {
  agentId: string
  found: boolean | null
}

export interface NativeResolveSourcesInput {
  scope: string
  fromComputer: boolean
  disabledLogAgents: string[]
  sharedWith: Record<string, string>
  logs: NativeLogStateEntry[]
  stats: NativeSourceStatsInput[]
  baseReaders: string[]
  dynamicBaseReaders: string[]
}

export interface NativeDedupeDiffInput {
  activeReaders: string[]
  prevSharedWith: Record<string, string>
  nextSharedWith: Record<string, string>
  prevCanonicalKeys: Record<string, string[]>
  nextCanonicalKeys: Record<string, string[]>
  stats: NativeSourceStatsInput[]
}

export interface NativeDedupeDiffOutput {
  changedLocations: string[]
  unshared: string[]
  resetLogs: string[]
  pendingFullScanAdd: string[]
  pendingFullScanRemove: string[]
  sharedChanged: boolean
}

export interface NativeProjectUsage {
  agentId: string
  project: string | null
  scratch: boolean
  plugin: string | null
  input: number
  output: number
  reasoning: number
  cacheRead: number
  cacheWrite: number
  requests: number
  unknownRequests?: number | null
  turns: number
  cost: number | null
  unpricedTokens: number
  cacheSaved: number
}

export interface NativeAgentTokenParts {
  agentId: string
  input: number
  output: number
  reasoning: number
  cacheRead: number
  cacheWrite: number
  requests: number
  unknownRequests?: number | null
  turns: number
  cost: number | null
  unpricedTokens: number
  cacheSaved: number
}

export interface NativeUsageTotal {
  total: number
  byAgent: Record<string, number>
  requests: number
  unknownRequests?: number | null
  turns: number
  cost: number | null
  unpricedTokens: number
  cacheSaved: number
}

export interface NativeDiscoveredFile {
  path: string
  size: number
  mtimeNs: string
}

export interface NativeDiscoveredFilesResult {
  foundAny: boolean
  files: NativeDiscoveredFile[]
  warnings: string[]
}

export interface NativeCodexRolloutFile {
  path: string
  name: string
  rolloutId: string
  leadingId: string | null
  compressed: boolean
  size: number
  mtimeNs: string
  ino: string
}

export interface NativeCodexDiscoveryResult {
  foundAny: boolean
  files: NativeCodexRolloutFile[]
  pickedIndices: number[]
  warnings: string[]
}

export interface NativeGrokDiscoveredSession {
  kind: string
  usageFile: string
  metaFile: string
  updatesFile: string | null
  sessionDirName: string
  project: string | null
  size: number
  mtimeNs: string
  metaMtimeNs: string
}

export interface NativeGrokDiscoveryResult {
  foundAny: boolean
  sessions: NativeGrokDiscoveredSession[]
  warnings: string[]
}

export interface NativeAgyRootsInput {
  home: string
  platform: string
  geminiDir: string | null
  extraHomesJson: string | null
  thirdPartyHome: string | null
  extraPaths: string[] | null
}

export interface NativeAgyProductRoot {
  agentId: string
  root: string
}

export interface NativeAgyDiscoveredDb {
  agentId: string
  file: string
  sessionId: string
  size: number
  mtimeNs: string
  bytes: number
}

export interface NativeAgyDiscoveredTranscript {
  agentId: string
  file: string
  sessionId: string
  size: number
  mtimeNs: string
}

export interface NativeAgySourcesDiscoveryResult {
  foundAnyRoot: boolean
  dbs: NativeAgyDiscoveredDb[]
  transcripts: NativeAgyDiscoveredTranscript[]
  warnings: string[]
}

export interface NativeAgySessionSource {
  kind: string
  appDataDir: string
  file: string
  statSig: string
}

export type NativeAgyStepInput = NativeAntigravityTranscriptStep

export interface NativeTokenTotals {
  total: number
  input: number
  output: number
  thought: number | null
  cacheRead: number | null
  cacheWrite: number | null
}

export interface NativeAgyStepsBuildResult {
  rows: NativeUsageRow[]
  lastResolvedModel: string | null
  hasUnresolved: boolean
  hasInferredSteps: boolean
  totals: NativeTokenTotals | null
}

export interface NativeSqliteChange {
  file: string
  size: number
  mtimeNs: string
  bytes: number
}

export interface NativeDbSessionBatch {
  sessionId: string
  incomplete: boolean
  rows: NativeUsageRow[]
}

export interface NativeOpenCodeSessionInfo {
  id: string
  directory: string | null
  updated: number
  created: number | null
}

export interface NativeOpenCodeSessionsResult {
  layout: number
  busy: boolean
  sessions: NativeOpenCodeSessionInfo[]
}

export interface NativeOpenCodeScanRequest {
  file: string
  agentId: string
  layout: number
  sessions: NativeOpenCodeSessionInfo[]
  keyPrefix?: string
  skipCopied?: boolean
}

export interface NativeOpenCodeScanResult {
  busy: boolean
  complete: boolean
  batches: NativeDbSessionBatch[]
  warnings: string[]
}

export interface NativeZCodeSessionGroup {
  sessionId: string
  watermark: string
  runningCount: number
}

export interface NativeZCodeSessionsResult {
  hasModelUsage: boolean
  busy: boolean
  groups: NativeZCodeSessionGroup[]
}

export interface NativeZCodeScanRequest {
  file: string
  agentId: string
  fallbackAt: number
  sessionIds: string[]
}

export interface NativeZCodeScanResult {
  busy: boolean
  complete: boolean
  batches: NativeDbSessionBatch[]
  warnings: string[]
}

export interface NativeAgyWorkspacesResult {
  workspaces: Record<string, string>
  warnings: string[]
}

export interface NativeAgyDescendantsRequest {
  home: string
  platform: string
  excludeSessionIds: string[]
  parentSessionIds?: string[]
  childSessionIds?: string[]
  includeDescendants?: boolean
}

export interface NativeAgyDescendant {
  id: string
  normId: string
  appDataDir: string | null
  project: string | null
}

export interface NativeAgyDescendantsResult {
  descendants: NativeAgyDescendant[]
  warnings: string[]
}

export interface NativeDbLogEntry {
  level: 'info' | 'warn' | 'error'
  message: string
}

export interface NativeUsageRead<Row> {
  status: string
  logs: NativeDbLogEntry[]
  rows: Row[]
}

/** One-shot reads for a desktop without an open usage worker. */
export interface NativeUsageReads {
  usageReadStats(file: string, nowMs: number): Promise<NativeUsageRead<NativeSourceStats>>
  usageReadTotals(
    file: string,
    from: number,
    to: number,
    sources: Record<string, string>,
    nowMs: number,
  ): Promise<NativeUsageRead<NativeAgentTokenParts>>
}

export interface NativeUsageRowInput {
  key: string
  source: string
  agentId: string
  sessionId: string | null
  project: string | null
  model: string
  at: number
  input: number
  output: number
  reasoning: number | null
  cacheRead: number
  cacheWrite: number
  cacheWriteHour: number
  turn: number
  modelTurn: number | null
  usageUnknown?: boolean | null
  cost: number | null
  copied: boolean | null
}

export interface NativeFileCursorInput {
  id: string
  agentId: string
  size: number
  mtimeNs: string
  offset: number
  tail: number | null
  state: string | null
}

export interface NativeFileCursor {
  id: string
  agentId: string
  size: number
  mtimeNs: string
  offset: number
  tail: number | null
  state: string | null
}

export interface NativeSummaryRequest {
  dayStarts: number[]
  from: number
  to: number
  sources: Record<string, string>
  clock: ClockRequest | null
  filter: { model?: string; projects?: string[] } | null
  nowMs: number
}

export interface NativeDbSummary {
  days: DayUsage[]
  clock: HourUsage[]
  models: ModelUsage[]
  projects: Omit<ProjectUsage, 'scratch'>[]
  pricesAsOf: string
}

export interface NativeSourceStats {
  agentId: string
  source: string
  rows: number
  first: number
  last: number
}

export interface NativeUsageReclaimResult {
  autoVacuum: number
  before: number
  after: number
}

export interface NativeUsagePragmas {
  autoVacuum: number
  pageCount: number
  freelistCount: number
}

export interface NativeBucketQuery {
  from: number
  to: number
  agentId: string | null
  source: string | null
  projects: string[] | null
  limit: number
  nowMs: number
}

export interface NativeBucketRow {
  quarter: number
  source: string
  agentId: string
  model: string
  project: string
  requests: number
  turns: number
  input: number
  output: number
  reasoning: number
  cacheRead: number
  cacheWrite: number
  cacheWriteHour: number
  cost: number | null
}

export interface NativeBucketPage {
  rows: NativeBucketRow[]
  next: number | null
}

export interface NativeSettleResult {
  changed: number
  more: boolean
}

export interface NativeHarnessCursor {
  id: string
  agentId: string
}

export interface NativeUsageDbHandle {
  readonly open: boolean
  readonly status: string
  drainLogs(): NativeDbLogEntry[]
  write(
    rows: NativeUsageRowInput[],
    cursor: NativeFileCursorInput | null | undefined,
    totals: NativeSessionTotals | null | undefined,
    nowMs: number,
  ): number
  cursor(id: string, nowMs: number): NativeFileCursor | null
  projects(nowMs: number): string[]
  buckets(query: NativeBucketQuery): NativeBucketPage
  summary(request: NativeSummaryRequest): NativeDbSummary
  totals(
    from: number,
    to: number,
    sources: Record<string, string>,
    nowMs: number,
  ): NativeAgentTokenParts[]
  stats(nowMs: number): NativeSourceStats[]
  sessionTurnUsage(
    sessionId: string,
    turnEntryIds: string[] | null | undefined,
    nowMs: number,
  ): Record<string, NativeTurnUsage>
  subagentTurnUsage(agentId: string, acpSessionId: string, nowMs: number): NativeTurnUsage | null
  settle(limit: number, nowMs: number): NativeSettleResult
  settleHidden(agentId: string, nowMs: number): number
  cursorsOf(harness: string, nowMs: number): NativeHarnessCursor[]
  releaseLogs(
    agentId: string,
    files: string[],
    keys: string[],
    unread: string[],
    nowMs: number,
  ): number
  removeLogs(agentId: string, includeAdded: boolean | null | undefined, nowMs: number): void
  clearRecord(nowMs: number): void
  reclaim(pages: number | null | undefined, nowMs: number): NativeUsageReclaimResult
  checkpointPassive(nowMs: number): void
  shrinkMemory(nowMs: number): void
  foldWal(minBytes: number | null | undefined, nowMs: number): boolean
  pragmas(nowMs: number): NativeUsagePragmas
  close(checkpoint?: boolean | null): void
}

export interface NativeUsageStatsKernel extends NativeUsageReads {
  usageReadAgyConversation(request: {
    file: string
    agentId: string
    sessionId: string
    fallbackAt: number
    project: string | null
    previous: string | null
    source: string | null
    keyPrefix: string | null
    summarize: boolean
    customKeys: boolean
  }): Promise<
    | ({
        state: string
        hasSteps: boolean
      } & (
        | { usage: NativeAgyStepsBuildResult; steps?: undefined }
        | { steps: NativeAgyStepInput[]; usage?: undefined }
      ))
    | null
  >
  usageCanonicalModel(model: string): string
  usageNormalizeModel(name?: string | null): string
  usagePricesAsOf(): string
  usagePriceFor(model: string): NativeModelPrice | null
  usageEstimateRowCost(row: NativeRowCostInput): NativeRowCostEstimate
  usageKeepsNewer(stored: NativeRowCostInput, next: NativeRowCostInput): boolean
  usageRecordRows(turn: NativeRecordedTurn): NativeUsageRow[]
  usageParseTurnEntryId(key: string, sessionId: string, model: string): string | null
  usageBuildTurnUsage(
    rows: NativeRowCostInput[],
    subscription?: boolean | null,
  ): NativeTurnUsage | null
  usageRepriceTurnUsage(usage: NativeTurnUsage): NativeTurnUsage | null
  usageResolveZcodeInputTokens(
    rawInput: number,
    output: number,
    cacheRead: number,
    cacheWrite: number,
    reportedTotal?: number | null,
  ): number
  usageCanonicalLocationKey(rawPath: string, home: string, platform: string): Promise<string>
  usageDeduplicateReaderLocations(
    entries: NativeReaderLocationInput[],
    home: string,
    platform: string,
  ): Promise<NativeDedupeResult>
  usageDeduplicateCanonicalLocations(entries: NativeReaderLocationInput[]): NativeDedupeResult
  usageResolveSources(input: NativeResolveSourcesInput): Record<string, string>
  usageComputeDedupeDiff(input: NativeDedupeDiffInput): NativeDedupeDiffOutput
  usageMergeProjects(rows: NativeProjectUsage[]): NativeProjectUsage[]
  usageAggregateTotals(rows: NativeAgentTokenParts[]): NativeUsageTotal
  usageDiscoverClaudeLogs(roots: string[], platform: string): Promise<NativeDiscoveredFilesResult>
  usageDiscoverCodexRollouts(
    homes: string[],
    directDirs: string[],
    platform: string,
  ): Promise<NativeCodexDiscoveryResult>
  usageDiscoverPiLogs(roots: string[], platform: string): Promise<NativeDiscoveredFilesResult>
  usageDiscoverGrokSessions(roots: string[], platform: string): Promise<NativeGrokDiscoveryResult>
  usageDiscoverAntigravityRoots(input: NativeAgyRootsInput): Promise<NativeAgyProductRoot[]>
  usageDiscoverAntigravityRootsSync(input: NativeAgyRootsInput): NativeAgyProductRoot[]
  usageDiscoverAntigravitySources(
    roots: NativeAgyProductRoot[],
  ): Promise<NativeAgySourcesDiscoveryResult>
  usageProbeAntigravitySessionSource(
    sessionId: string,
    home: string,
    appDataDir?: string | null,
  ): Promise<NativeAgySessionSource | null>
  usageBuildAntigravityStepRows(
    steps: NativeAgyStepInput[],
    agentId: string,
    normCid: string,
    project: string | null | undefined,
    seedPrevModel: string | null | undefined,
    source?: string | null,
    keyPrefix?: string | null,
  ): NativeAgyStepsBuildResult
  usageDedupeAntigravityRows(
    steps: NativeAgyStepInput[],
    agentId: string,
    normCid: string,
    project: string | null | undefined,
    source?: string | null,
    keyPrefix?: string | null,
  ): NativeAgyStepsBuildResult
  usageStatSqliteFiles(files: string[]): Promise<NativeSqliteChange[]>
  usageListOpencodeSessions(file: string): Promise<NativeOpenCodeSessionsResult>
  usageScanOpencodeSessions(request: NativeOpenCodeScanRequest): Promise<NativeOpenCodeScanResult>
  usageListZcodeSessions(file: string): Promise<NativeZCodeSessionsResult>
  usageScanZcodeSessions(request: NativeZCodeScanRequest): Promise<NativeZCodeScanResult>
  usageReadAntigravityWorkspaces(
    roots: string[],
    platform: string,
  ): Promise<NativeAgyWorkspacesResult>
  usageDiscoverAntigravityDescendants(
    request: NativeAgyDescendantsRequest,
  ): Promise<NativeAgyDescendantsResult>
  openUsageDb(file: string, nowMs: number): NativeUsageDbHandle
}

const MISSING_KERNEL_MSG = 'The native host kernel does not expose usage statistics operations'

export function resolveStatsKernel(kernel?: NativeUsageStatsKernel): NativeUsageStatsKernel {
  const resolved: NativeUsageStatsKernel = kernel ?? hostKernel()
  if (
    typeof resolved.usagePricesAsOf !== 'function' ||
    typeof resolved.usagePriceFor !== 'function' ||
    typeof resolved.openUsageDb !== 'function' ||
    typeof resolved.usageResolveSources !== 'function'
  ) {
    throw new Error(MISSING_KERNEL_MSG)
  }
  return resolved
}

export function fromNativeUsageRow(row: NativeUsageRow, includeNullCost = false): UsageRow {
  return {
    key: row.key,
    source: row.source as UsageSource,
    agentId: row.agentId as AgentId,
    sessionId: row.sessionId,
    project: row.project,
    model: row.model,
    at: row.at,
    input: row.input,
    output: row.output,
    reasoning: row.reasoning,
    cacheRead: row.cacheRead,
    cacheWrite: row.cacheWrite,
    cacheWrite1h: row.cacheWriteHour,
    turn: row.turn,
    ...(row.cost !== null || includeNullCost ? { cost: row.cost } : {}),
    ...(row.copied === true ? { copied: true } : {}),
  }
}

export function toNativeUsageRowInput(row: UsageRow): NativeUsageRowInput {
  return {
    key: row.key,
    source: row.source,
    agentId: row.agentId,
    sessionId: row.sessionId,
    project: row.project,
    model: row.model,
    at: row.at,
    input: row.input,
    output: row.output,
    reasoning: row.reasoning,
    cacheRead: row.cacheRead,
    cacheWrite: row.cacheWrite,
    cacheWriteHour: row.cacheWrite1h,
    turn: row.turn,
    modelTurn: row.modelTurn ?? null,
    usageUnknown: row.usageUnknown ?? null,
    cost: row.cost ?? null,
    copied: row.copied === true ? true : null,
  }
}

export function toNativeSessionTotals(totals: SessionTotals): NativeSessionTotals {
  return {
    sessionId: totals.sessionId,
    agentId: totals.agentId,
    project: totals.project ?? null,
    whole: totals.whole,
    next: totals.next ?? null,
    totals: totals.totals.map((item) => ({
      seq: item.seq,
      at: item.at,
      until: item.until ?? null,
      start: item.start ?? null,
      base: item.base,
      models: item.models.map((m) => ({
        model: m.model,
        input: m.input,
        output: m.output,
        cacheRead: m.cacheRead,
        cacheWrite: m.cacheWrite,
        cacheWriteHour: m.cacheWrite1h,
      })),
    })),
  }
}

export function toNativeBucketQuery(query: BucketQuery, nowMs: number): NativeBucketQuery {
  return {
    from: query.from,
    to: query.to,
    agentId: query.agentId ?? null,
    source: query.source ?? null,
    projects: query.projects ? [...query.projects] : null,
    limit: query.limit,
    nowMs,
  }
}

export function fromNativeBucketPage(page: NativeBucketPage): BucketPage {
  return {
    rows: page.rows.map((row) => ({
      quarter: row.quarter,
      source: row.source === 'log' ? 'log' : 'kettu',
      agentId: row.agentId as AgentId,
      model: row.model,
      project: row.project,
      requests: row.requests,
      turns: row.turns,
      input: row.input,
      output: row.output,
      reasoning: row.reasoning,
      cacheRead: row.cacheRead,
      cacheWrite: row.cacheWrite,
      cacheWrite1h: row.cacheWriteHour,
      cost: row.cost ?? null,
    })),
    next: page.next ?? null,
  }
}

export function toNativeCursorInput(cursor: FileCursor): NativeFileCursorInput {
  return {
    id: cursor.id,
    agentId: cursor.agentId,
    size: cursor.size,
    mtimeNs: cursor.mtimeNs.toString(),
    offset: cursor.offset,
    tail: cursor.tail,
    state: cursor.state,
  }
}

export function fromNativeCursor(cursor: NativeFileCursor): FileCursor {
  return {
    id: cursor.id,
    agentId: cursor.agentId as AgentId,
    size: cursor.size,
    mtimeNs: BigInt(cursor.mtimeNs),
    offset: cursor.offset,
    tail: cursor.tail,
    state: cursor.state,
  }
}

function fromNativeTurnModel(item: NativeTurnModelUsage): TurnModelUsage {
  return {
    model: item.model,
    input: item.input,
    output: item.output,
    ...(item.reasoning !== undefined && item.reasoning !== null && item.reasoning > 0
      ? { reasoning: item.reasoning }
      : {}),
    cacheRead: item.cacheRead,
    cacheWrite: item.cacheWrite,
    costUsd: item.costUsd ?? null,
  }
}

export function fromNativeTurnUsage(usage: NativeTurnUsage): TurnUsage {
  return {
    models: usage.models.map(fromNativeTurnModel),
    costUsd: usage.costUsd ?? null,
    ...(usage.partialCost === true ? { partialCost: true as const } : {}),
    ...(usage.subscription !== undefined && usage.subscription !== null
      ? { subscription: usage.subscription }
      : {}),
    ...(usage.pricesAsOf !== undefined && usage.pricesAsOf !== null
      ? { pricesAsOf: usage.pricesAsOf }
      : {}),
  }
}

function toNativeRowCostInput(
  row: Pick<
    UsageRow,
    | 'model'
    | 'input'
    | 'output'
    | 'reasoning'
    | 'cacheRead'
    | 'cacheWrite'
    | 'cacheWrite1h'
    | 'cost'
  >,
): NativeRowCostInput {
  return {
    model: row.model,
    input: row.input,
    output: row.output,
    reasoning: row.reasoning ?? null,
    cacheRead: row.cacheRead,
    cacheWrite: row.cacheWrite,
    cacheWriteHour: row.cacheWrite1h,
    cost: row.cost ?? null,
  }
}

function toNativeTokenTotals(tokens: TokenTotals): NativeTokenTotalsInput {
  return {
    total: tokens.total ?? null,
    input: tokens.input,
    output: tokens.output,
    thought: tokens.thought ?? null,
    cacheRead: tokens.cacheRead ?? null,
    cacheWrite: tokens.cacheWrite ?? null,
  }
}

export function canonicalModelNative(model: string, kernel?: NativeUsageStatsKernel): string {
  return resolveStatsKernel(kernel).usageCanonicalModel(model)
}

export function normalizeModelNative(
  name: string | null | undefined,
  kernel?: NativeUsageStatsKernel,
): string {
  return resolveStatsKernel(kernel).usageNormalizeModel(name ?? null)
}

export function priceForNative(model: string, kernel?: NativeUsageStatsKernel): ModelPrice | null {
  const res = resolveStatsKernel(kernel).usagePriceFor(model)
  if (!res) return null
  return {
    input: res.input,
    output: res.output,
    cacheRead: res.cacheRead,
    cacheWrite: res.cacheWrite,
    ...(res.cacheWriteHour !== undefined ? { cacheWrite1h: res.cacheWriteHour } : {}),
  }
}

export function estimateRowCostNative(
  row: Pick<
    UsageRow,
    | 'model'
    | 'input'
    | 'output'
    | 'reasoning'
    | 'cacheRead'
    | 'cacheWrite'
    | 'cacheWrite1h'
    | 'cost'
  >,
  kernel?: NativeUsageStatsKernel,
): { costUsd: number | null; fromPriceList: boolean } {
  return resolveStatsKernel(kernel).usageEstimateRowCost(toNativeRowCostInput(row))
}

export function keepsNewerNative(
  stored: UsageRow,
  next: UsageRow,
  kernel?: NativeUsageStatsKernel,
): boolean {
  return resolveStatsKernel(kernel).usageKeepsNewer(
    toNativeRowCostInput(stored),
    toNativeRowCostInput(next),
  )
}

export function recordRowsNative(turn: RecordedTurn, kernel?: NativeUsageStatsKernel): UsageRow[] {
  const res = resolveStatsKernel(kernel).usageRecordRows({
    sessionId: turn.sessionId,
    acpSessionId: turn.acpSessionId,
    agentId: turn.agentId,
    project: turn.project ?? null,
    turnEntryId: turn.turnEntryId,
    at: turn.at,
    tokens: turn.tokens ? toNativeTokenTotals(turn.tokens) : null,
    models: (turn.models ?? []).map((entry) => ({
      model: entry.model,
      tokens: toNativeTokenTotals(entry.tokens),
    })),
    model: turn.model ?? null,
  })
  return res.map((row) => ({ ...fromNativeUsageRow(row), modelTurn: 1 }))
}

export function parseTurnEntryIdNative(
  key: string,
  sessionId: string,
  model: string,
  kernel?: NativeUsageStatsKernel,
): string | null {
  return resolveStatsKernel(kernel).usageParseTurnEntryId(key, sessionId, model) ?? null
}

export function buildTurnUsageNative(
  rows: readonly Pick<
    UsageRow,
    | 'model'
    | 'input'
    | 'output'
    | 'reasoning'
    | 'cacheRead'
    | 'cacheWrite'
    | 'cacheWrite1h'
    | 'cost'
  >[],
  options?: { subscription?: boolean },
  kernel?: NativeUsageStatsKernel,
): TurnUsage | null {
  const res = resolveStatsKernel(kernel).usageBuildTurnUsage(
    rows.map(toNativeRowCostInput),
    options?.subscription,
  )
  return res ? fromNativeTurnUsage(res) : null
}

export function repriceTurnUsageNative(
  usage: TurnUsage,
  kernel?: NativeUsageStatsKernel,
): TurnUsage {
  if (usage.costUsd !== null && usage.partialCost !== true) return usage
  const res = resolveStatsKernel(kernel).usageRepriceTurnUsage({
    models: usage.models.map((item) => ({
      model: item.model,
      input: item.input,
      output: item.output,
      reasoning: item.reasoning ?? null,
      cacheRead: item.cacheRead,
      cacheWrite: item.cacheWrite,
      costUsd: item.costUsd,
    })),
    costUsd: usage.costUsd,
    partialCost: usage.partialCost ?? null,
    subscription: usage.subscription ?? null,
    pricesAsOf: usage.pricesAsOf ?? null,
  })
  return res ? fromNativeTurnUsage(res) : usage
}

export function resolveZCodeInputTokensNative(
  rawInput: number,
  output: number,
  cacheRead: number,
  cacheWrite: number,
  reportedTotal: number | null,
  kernel?: NativeUsageStatsKernel,
): number {
  return resolveStatsKernel(kernel).usageResolveZcodeInputTokens(
    rawInput,
    output,
    cacheRead,
    cacheWrite,
    reportedTotal,
  )
}

export async function canonicalLocationKeyNative(
  rawPath: string,
  home: string,
  platform: Platform,
  kernel?: NativeUsageStatsKernel,
): Promise<string> {
  return resolveStatsKernel(kernel).usageCanonicalLocationKey(rawPath, home, platform)
}

export function deduplicateReaderLocationsNative(
  entries: readonly { agentId: AgentId; locations: readonly string[] }[],
  home: string,
  platform: Platform,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeDedupeResult> {
  return resolveStatsKernel(kernel).usageDeduplicateReaderLocations(
    entries.map((entry) => ({ agentId: entry.agentId, locations: [...entry.locations] })),
    home,
    platform,
  )
}

export function deduplicateCanonicalLocationsNative(
  entries: readonly { agentId: AgentId; locations: readonly string[] }[],
  kernel?: NativeUsageStatsKernel,
): NativeDedupeResult {
  return resolveStatsKernel(kernel).usageDeduplicateCanonicalLocations(
    entries.map((entry) => ({ agentId: entry.agentId, locations: [...entry.locations] })),
  )
}

export function resolveSourcesNative(
  input: {
    scope: UsageScope
    fromComputer: boolean
    disabledLogAgents: readonly AgentId[]
    sharedWith: ReadonlyMap<AgentId, AgentId>
    logs: ReadonlyMap<AgentId, { found: boolean | null }>
    stats: readonly SourceStats[]
    baseReaders: readonly AgentId[]
    dynamicBaseReaders: readonly AgentId[]
  },
  kernel?: NativeUsageStatsKernel,
): SourceMap {
  const sharedWith: Record<string, string> = {}
  for (const [k, v] of input.sharedWith) sharedWith[k] = v
  const logs: NativeLogStateEntry[] = []
  for (const [agentId, state] of input.logs) logs.push({ agentId, found: state.found })
  const raw = resolveStatsKernel(kernel).usageResolveSources({
    scope: input.scope,
    fromComputer: input.fromComputer,
    disabledLogAgents: [...input.disabledLogAgents],
    sharedWith,
    logs,
    stats: input.stats.map((s) => ({ agentId: s.agentId, source: s.source, rows: s.rows })),
    baseReaders: [...input.baseReaders],
    dynamicBaseReaders: [...input.dynamicBaseReaders],
  })
  return raw as SourceMap
}

export function computeDedupeDiffNative(
  input: {
    activeReaders: readonly AgentId[]
    prevSharedWith: ReadonlyMap<AgentId, AgentId>
    nextSharedWith: ReadonlyMap<AgentId, AgentId>
    prevCanonicalKeys: ReadonlyMap<AgentId, string[]>
    nextCanonicalKeys: ReadonlyMap<AgentId, string[]>
    stats: readonly SourceStats[]
  },
  kernel?: NativeUsageStatsKernel,
): NativeDedupeDiffOutput {
  const toRecord = <V>(map: ReadonlyMap<string, V>): Record<string, V> => {
    const out: Record<string, V> = {}
    for (const [k, v] of map) out[k] = v
    return out
  }
  return resolveStatsKernel(kernel).usageComputeDedupeDiff({
    activeReaders: [...input.activeReaders],
    prevSharedWith: toRecord(input.prevSharedWith),
    nextSharedWith: toRecord(input.nextSharedWith),
    prevCanonicalKeys: toRecord(input.prevCanonicalKeys),
    nextCanonicalKeys: toRecord(input.nextCanonicalKeys),
    stats: input.stats.map((s) => ({ agentId: s.agentId, source: s.source, rows: s.rows })),
  })
}

export function mergeProjectsNative(
  rows: readonly ProjectUsage[],
  kernel?: NativeUsageStatsKernel,
): ProjectUsage[] {
  const merged = resolveStatsKernel(kernel).usageMergeProjects(
    rows.map((row) => ({
      agentId: row.agentId,
      project: row.project,
      scratch: row.scratch,
      plugin: row.plugin ?? null,
      input: row.input,
      output: row.output,
      reasoning: row.reasoning,
      cacheRead: row.cacheRead,
      cacheWrite: row.cacheWrite,
      requests: row.requests,
      unknownRequests: row.unknownRequests ?? null,
      turns: row.turns,
      cost: row.cost,
      unpricedTokens: row.unpricedTokens,
      cacheSaved: row.cacheSaved,
    })),
  )
  return merged.map((row) => ({
    agentId: row.agentId as AgentId,
    project: row.project ?? null,
    scratch: row.scratch,
    ...(row.plugin ? { plugin: row.plugin } : {}),
    input: row.input,
    output: row.output,
    reasoning: row.reasoning,
    cacheRead: row.cacheRead,
    cacheWrite: row.cacheWrite,
    requests: row.requests,
    ...(row.unknownRequests && { unknownRequests: row.unknownRequests }),
    turns: row.turns,
    cost: row.cost ?? null,
    unpricedTokens: row.unpricedTokens,
    cacheSaved: row.cacheSaved,
  }))
}

export function aggregateTotalsNative(
  rows: readonly (TokenParts & { agentId: AgentId })[],
  kernel?: NativeUsageStatsKernel,
): UsageTotal {
  const res = resolveStatsKernel(kernel).usageAggregateTotals(
    rows.map((row) => ({
      agentId: row.agentId,
      input: row.input,
      output: row.output,
      reasoning: row.reasoning,
      cacheRead: row.cacheRead,
      cacheWrite: row.cacheWrite,
      requests: row.requests,
      unknownRequests: row.unknownRequests ?? null,
      turns: row.turns,
      cost: row.cost,
      unpricedTokens: row.unpricedTokens,
      cacheSaved: row.cacheSaved,
    })),
  )
  return {
    total: res.total,
    byAgent: res.byAgent as UsageTotal['byAgent'],
    requests: res.requests,
    ...(res.unknownRequests && { unknownRequests: res.unknownRequests }),
    turns: res.turns,
    cost: res.cost,
    unpricedTokens: res.unpricedTokens,
    cacheSaved: res.cacheSaved,
  }
}

export function discoverClaudeLogsNative(
  roots: readonly string[],
  platform: Platform,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeDiscoveredFilesResult> {
  return resolveStatsKernel(kernel).usageDiscoverClaudeLogs([...roots], platform)
}

export function discoverCodexRolloutsNative(
  homes: readonly string[],
  directDirs: readonly string[],
  platform: Platform,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeCodexDiscoveryResult> {
  return resolveStatsKernel(kernel).usageDiscoverCodexRollouts(
    [...homes],
    [...directDirs],
    platform,
  )
}

export function discoverPiLogsNative(
  roots: readonly string[],
  platform: Platform,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeDiscoveredFilesResult> {
  return resolveStatsKernel(kernel).usageDiscoverPiLogs([...roots], platform)
}

export function discoverGrokSessionsNative(
  roots: readonly string[],
  platform: Platform,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeGrokDiscoveryResult> {
  return resolveStatsKernel(kernel).usageDiscoverGrokSessions([...roots], platform)
}

export function discoverAntigravityRootsNative(
  input: NativeAgyRootsInput,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeAgyProductRoot[]> {
  return resolveStatsKernel(kernel).usageDiscoverAntigravityRoots(input)
}

export function discoverAntigravityRootsSyncNative(
  input: NativeAgyRootsInput,
  kernel?: NativeUsageStatsKernel,
): NativeAgyProductRoot[] {
  return resolveStatsKernel(kernel).usageDiscoverAntigravityRootsSync(input)
}

export function discoverAntigravitySourcesNative(
  roots: readonly NativeAgyProductRoot[],
  kernel?: NativeUsageStatsKernel,
): Promise<NativeAgySourcesDiscoveryResult> {
  return resolveStatsKernel(kernel).usageDiscoverAntigravitySources([...roots])
}

export function probeAntigravitySessionSourceNative(
  sessionId: string,
  home: string,
  appDataDir?: string | null,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeAgySessionSource | null> {
  return resolveStatsKernel(kernel).usageProbeAntigravitySessionSource(
    sessionId,
    home,
    appDataDir ?? null,
  )
}

export function buildAntigravityStepRowsNative(
  steps: readonly NativeAgyStepInput[],
  agentId: AgentId,
  normCid: string,
  project: string | null,
  seedPrevModel: string | null,
  source?: UsageSource,
  keyPrefix?: string,
  kernel?: NativeUsageStatsKernel,
): {
  rows: UsageRow[]
  lastResolvedModel: string | null
  hasUnresolved: boolean
  hasInferredSteps: boolean
} {
  const res = resolveStatsKernel(kernel).usageBuildAntigravityStepRows(
    [...steps],
    agentId,
    normCid,
    project,
    seedPrevModel,
    source ?? null,
    keyPrefix ?? null,
  )
  return {
    rows: res.rows.map((row) => fromNativeUsageRow(row)),
    lastResolvedModel: res.lastResolvedModel,
    hasUnresolved: res.hasUnresolved,
    hasInferredSteps: res.hasInferredSteps,
  }
}

export function dedupeAntigravityRowsNative(
  steps: readonly NativeAgyStepInput[],
  agentId: AgentId,
  normCid: string,
  project: string | null,
  source?: UsageSource,
  keyPrefix?: string,
  kernel?: NativeUsageStatsKernel,
): { rows: UsageRow[]; totals: TokenTotals | null } {
  const res = resolveStatsKernel(kernel).usageDedupeAntigravityRows(
    [...steps],
    agentId,
    normCid,
    project,
    source ?? null,
    keyPrefix ?? null,
  )
  return {
    rows: res.rows.map((row) => fromNativeUsageRow(row)),
    totals: res.totals,
  }
}

export function statSqliteFilesNative(
  files: readonly string[],
  kernel?: NativeUsageStatsKernel,
): Promise<NativeSqliteChange[]> {
  return resolveStatsKernel(kernel).usageStatSqliteFiles([...files])
}

export function listOpenCodeSessionsNative(
  file: string,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeOpenCodeSessionsResult> {
  return resolveStatsKernel(kernel).usageListOpencodeSessions(file)
}

export function scanOpenCodeSessionsNative(
  request: NativeOpenCodeScanRequest,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeOpenCodeScanResult> {
  return resolveStatsKernel(kernel).usageScanOpencodeSessions(request)
}

export function listZCodeSessionsNative(
  file: string,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeZCodeSessionsResult> {
  return resolveStatsKernel(kernel).usageListZcodeSessions(file)
}

export function scanZCodeSessionsNative(
  request: NativeZCodeScanRequest,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeZCodeScanResult> {
  return resolveStatsKernel(kernel).usageScanZcodeSessions(request)
}

export function readAntigravityWorkspacesNative(
  roots: readonly string[],
  platform: Platform,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeAgyWorkspacesResult> {
  return resolveStatsKernel(kernel).usageReadAntigravityWorkspaces([...roots], platform)
}

export function discoverAntigravityDescendantsNative(
  request: NativeAgyDescendantsRequest,
  kernel?: NativeUsageStatsKernel,
): Promise<NativeAgyDescendantsResult> {
  return resolveStatsKernel(kernel).usageDiscoverAntigravityDescendants(request)
}

export function openUsageDbNative(
  file: string,
  nowMs: number,
  kernel?: NativeUsageStatsKernel,
): NativeUsageDbHandle {
  return resolveStatsKernel(kernel).openUsageDb(file, nowMs)
}

export function toSourceRecord(sources: SourceMap): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(sources)) {
    if (v !== undefined) out[k] = v
  }
  return out
}

export function fromNativeStats(rows: NativeSourceStats[]): SourceStats[] {
  return rows.map((row) => ({
    agentId: row.agentId as AgentId,
    source: row.source as UsageSource,
    rows: row.rows,
    first: row.first,
    last: row.last,
  }))
}

export function fromNativeTotals(
  rows: NativeAgentTokenParts[],
): (TokenParts & { agentId: AgentId })[] {
  return rows.map((row) => ({
    agentId: row.agentId as AgentId,
    input: row.input,
    output: row.output,
    reasoning: row.reasoning,
    cacheRead: row.cacheRead,
    cacheWrite: row.cacheWrite,
    requests: row.requests,
    ...(row.unknownRequests && { unknownRequests: row.unknownRequests }),
    turns: row.turns,
    cost: row.cost ?? null,
    unpricedTokens: row.unpricedTokens,
    cacheSaved: row.cacheSaved,
  }))
}

export function toNativeSummaryRequest(
  dayStarts: readonly number[],
  from: number,
  to: number,
  sources: SourceMap,
  clock: ClockRequest | undefined,
  filter: DbSummaryFilter | undefined,
  nowMs: number,
): NativeSummaryRequest {
  return {
    dayStarts: [...dayStarts],
    from,
    to,
    sources: toSourceRecord(sources),
    clock: clock ?? null,
    filter: filter
      ? {
          ...(filter.model !== undefined ? { model: filter.model } : {}),
          ...(filter.projects !== undefined ? { projects: [...filter.projects] } : {}),
        }
      : null,
    nowMs,
  }
}

export function normalizeDbStatus(raw: string): UsageDbStatus {
  if (
    raw === 'ok' ||
    raw === 'created' ||
    raw === 'recovered' ||
    raw === 'newer' ||
    raw === 'unavailable'
  ) {
    return raw
  }
  return 'unavailable'
}

function normalizedUsage<T extends { unknownRequests?: number; cost: number | null }>(row: T): T {
  const result = { ...row, cost: row.cost ?? null }
  if (!result.unknownRequests) delete result.unknownRequests
  return result
}

export function normalizeDbSummary(raw: NativeDbSummary): DbSummary {
  return {
    days: raw.days.map(normalizedUsage),
    clock: raw.clock.map(normalizedUsage),
    models: raw.models.map(normalizedUsage),
    projects: raw.projects.map((p) => ({
      ...normalizedUsage(p),
      project: p.project ?? null,
    })),
    pricesAsOf: raw.pricesAsOf,
  }
}
