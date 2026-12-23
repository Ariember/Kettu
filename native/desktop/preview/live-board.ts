// Live session board background task service for GPUI --live mode.
// Projects bound SessionView.background strictly through a whitelist, sanitizes
// output/metadata (stripping ANSI/control chars and masking credentials), and
// guards sessions.taskLog / sessions.taskOutput / sessions.stopTask with row
// binding, upstream bot-work writability, and capability checks.
import { Buffer } from 'node:buffer'
import type { HostEvent, SessionSummary } from '@shared/agent-host'
import { isAutoFixEligible, sanitizeAutoFixSummary, type AutoFixWatch } from '@shared/autofix'
import { isBotWorkReadOnly } from '@shared/bots'
import type { Issue, PullRequest, PullRequestStack, ReferenceLookup } from '@shared/git'
import { PortRequestError } from '@shared/port-rpc'
import {
  backgroundTaskOutputReadable,
  backgroundTaskStopCapability,
  type BackgroundTaskSchedule,
  type BackgroundTaskStopCapability,
  type BackgroundTaskView,
  type SessionView,
} from '@shared/thread'
import type { ServiceContext } from './live-services'
import { messageAnchor, PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_U32 = 0xffff_ffff
const MAX_TASK_ID_CHARS = 160
const MAX_TASKS = 256
const MAX_TITLE_CHARS = 180
const MAX_COMMAND_CHARS = 512
const MAX_SUMMARY_CHARS = 240
const MAX_OUTPUT_CHARS = 16_384
const DEFAULT_LOG_BYTES = 16 * 1024
const MIN_LOG_BYTES = 1024
const MAX_LOG_BYTES = 32 * 1024
const MAX_OFFSET_BYTES = 1_000_000_000

const LIST_KEYS = new Set(['action'])
const OUTPUT_KEYS = new Set(['action', 'taskId', 'beforeOffset', 'maxBytes'])
const STOP_KEYS = new Set(['action', 'taskId', 'confirmed'])
const CANCEL_SUBAGENT_KEYS = new Set(['action', 'sessionId'])
const GITHUB_SYNC_KEYS = new Set(['action', 'urls', 'fresh'])
const AUTOFIX_TOGGLE_KEYS = new Set(['action', 'url', 'enabled'])
const AUTOFIX_RETRY_KEYS = new Set(['action', 'url'])

const MAX_GITHUB_URLS = 64
const GITHUB_REF_URL_RE =
  /^https:\/\/github\.com\/([A-Za-z0-9._-]+)\/([A-Za-z0-9._-]+)\/(pull|issues|stack)\/([1-9]\d*)$/

const VALID_KINDS = new Set<BackgroundTaskView['kind']>(['shell', 'monitor', 'workflow', 'other'])
const VALID_STATUSES = new Set<BackgroundTaskView['status']>([
  'running',
  'completed',
  'failed',
  'stopped',
])
const VALID_CAPABILITIES = new Set<BackgroundTaskStopCapability>([
  'native',
  'process_tree',
  'ask_agent',
  'none',
])

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  conflict: 'conflict',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  method_not_found: 'unsupported_op',
  unknown_method: 'unsupported_op',
}

export type WireBoardTaskKind = 'shell' | 'monitor' | 'workflow' | 'timer' | 'cron' | 'other'
export type WireBoardTaskStatus = 'running' | 'completed' | 'failed' | 'stopped'

export interface WireBoardTaskSchedule {
  mode: 'timer' | 'cron' | 'timeout'
  fireAt?: number
  durationSeconds?: number
  cron?: string
}

export interface WireBoardTask {
  id: string
  kind: WireBoardTaskKind
  title: string
  command?: string
  status: WireBoardTaskStatus
  startedAt: number
  endedAt: number | null
  summary: string | null
  entryAnchor?: string
  stopCapability: BackgroundTaskStopCapability
  outputReadable: boolean
  daemon?: boolean
  schedule?: WireBoardTaskSchedule
}

export interface WireBoardListResult {
  action: 'list'
  tasks: WireBoardTask[]
  totalTasks: number
  truncated: boolean
}

export interface WireBoardOutputResult {
  action: 'output'
  taskId: string
  output: string
  startOffset: number
  endOffset: number
  totalBytes: number
  hasEarlier: boolean
  beforeOffset?: number
}

export interface WireBoardStopResult {
  action: 'stop'
  taskId: string
  capability: Exclude<BackgroundTaskStopCapability, 'none'>
  requested: true
}

export interface WireBoardCancelSubagentResult {
  action: 'cancelSubagent'
  sessionId: string
  requested: true
}

export interface WireGitHubRef {
  kind: 'pull' | 'issue' | 'stack' | 'unavailable'
  url: string
  title?: string
  number?: number
  state?: string
  head?: string
  base?: string
  additions?: number
  deletions?: number
  checksState?: string
  checksPassed?: number
  checksFailed?: number
  checksPending?: number
  review?: string | null
  mergeable?: string
  autoFixEligible?: boolean
  labels?: string[]
  comments?: number
  closedByNumber?: number | null
  itemCount?: number
  unavailableReason?: string
  updatedAt?: number
}

export interface WireAutoFixWatch {
  prUrl: string
  phase: AutoFixWatch['phase']
  summary: string | null
  haltReason: string | null
  failCount: number
  attemptCount: number
  updatedAt: number
}

export interface WireBoardGitHubSyncResult {
  action: 'githubSync'
  references: WireGitHubRef[]
  watches: WireAutoFixWatch[]
}

export interface WireBoardAutoFixResult {
  action: 'autofixToggle' | 'autofixRetry'
  watch: WireAutoFixWatch
}

export type WireBoardResult =
  | WireBoardListResult
  | WireBoardOutputResult
  | WireBoardStopResult
  | WireBoardCancelSubagentResult
  | WireBoardGitHubSyncResult
  | WireBoardAutoFixResult

type ParsedRequest =
  | { action: 'list' }
  | { action: 'output'; taskId: string; beforeOffset?: number; maxBytes: number }
  | { action: 'stop'; taskId: string }
  | { action: 'cancelSubagent'; sessionId: string }
  | { action: 'githubSync'; urls: string[]; fresh: boolean }
  | { action: 'autofixToggle'; url: string; enabled: boolean }
  | { action: 'autofixRetry'; url: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (isPortRequestErrorLike(error) && Object.hasOwn(HOST_ERROR_CODES, error.code)) {
    return HOST_ERROR_CODES[error.code]!
  }
  return toSafeErrorCode(error, fallback)
}

function isUnsupportedTaskLogError(error: unknown): boolean {
  if (!isPortRequestErrorLike(error)) return false
  return (
    error.code === 'method_not_found' ||
    error.code === 'unknown_method' ||
    error.code === 'unsupported'
  )
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseRequestToken(token: number): number {
  if (typeof token !== 'number' || !Number.isSafeInteger(token) || token < 1 || token > MAX_U32) {
    throw new PreviewError('invalid_token')
  }
  return token
}

function parseTaskId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_TASK_ID_CHARS ||
    value.trim().length === 0 ||
    /\p{Cc}/u.test(value) ||
    /[\ud800-\udfff]/u.test(value)
  ) {
    throw new PreviewError('invalid_entry')
  }
  return value
}

function parseGitHubRefUrl(value: unknown): string {
  if (typeof value !== 'string' || value.length > 512) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  if (!GITHUB_REF_URL_RE.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  if (action === 'list') {
    checkAllowedKeys(data, LIST_KEYS)
    return { action: 'list' }
  }
  if (action === 'output') {
    checkAllowedKeys(data, OUTPUT_KEYS)
    const taskId = parseTaskId(data.taskId)
    let beforeOffset: number | undefined
    if (data.beforeOffset !== undefined) {
      if (
        typeof data.beforeOffset !== 'number' ||
        !Number.isSafeInteger(data.beforeOffset) ||
        data.beforeOffset <= 0 ||
        data.beforeOffset > MAX_OFFSET_BYTES
      ) {
        throw new PreviewError('invalid_request')
      }
      beforeOffset = data.beforeOffset
    }
    let maxBytes = DEFAULT_LOG_BYTES
    if (data.maxBytes !== undefined) {
      if (
        typeof data.maxBytes !== 'number' ||
        !Number.isSafeInteger(data.maxBytes) ||
        data.maxBytes < MIN_LOG_BYTES ||
        data.maxBytes > MAX_LOG_BYTES
      ) {
        throw new PreviewError('invalid_request')
      }
      maxBytes = data.maxBytes
    }
    return {
      action: 'output',
      taskId,
      ...(beforeOffset !== undefined ? { beforeOffset } : {}),
      maxBytes,
    }
  }
  if (action === 'stop') {
    checkAllowedKeys(data, STOP_KEYS)
    const taskId = parseTaskId(data.taskId)
    if (data.confirmed !== undefined) {
      if (typeof data.confirmed !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (!data.confirmed) {
        throw new PreviewError('operation_restricted')
      }
    }
    return { action: 'stop', taskId }
  }
  if (action === 'cancelSubagent') {
    checkAllowedKeys(data, CANCEL_SUBAGENT_KEYS)
    const sessionId = parseTaskId(data.sessionId)
    return { action: 'cancelSubagent', sessionId }
  }
  if (action === 'githubSync') {
    checkAllowedKeys(data, GITHUB_SYNC_KEYS)
    if (!Array.isArray(data.urls) || data.urls.length > MAX_GITHUB_URLS) {
      throw new PreviewError('invalid_request')
    }
    const seen = new Set<string>()
    const urls: string[] = []
    for (const rawUrl of data.urls) {
      const normalized = parseGitHubRefUrl(rawUrl)
      if (!seen.has(normalized)) {
        seen.add(normalized)
        urls.push(normalized)
      }
    }
    if (data.fresh !== undefined && typeof data.fresh !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    return { action: 'githubSync', urls, fresh: data.fresh === true }
  }
  if (action === 'autofixToggle') {
    checkAllowedKeys(data, AUTOFIX_TOGGLE_KEYS)
    const url = parseGitHubRefUrl(data.url)
    if (typeof data.enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    return { action: 'autofixToggle', url, enabled: data.enabled }
  }
  if (action === 'autofixRetry') {
    checkAllowedKeys(data, AUTOFIX_RETRY_KEYS)
    const url = parseGitHubRefUrl(data.url)
    return { action: 'autofixRetry', url }
  }
  throw new PreviewError('unsupported_op')
}

function stripLoneSurrogates(text: string): string {
  let out = ''
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < text.length ? text.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += text[i]! + text[i + 1]!
        i++
      }
      continue
    }
    if (code >= 0xdc00 && code <= 0xdfff) continue
    out += text[i]!
  }
  return out
}

/** Strips ANSI CSI/OSC/ESC sequences without using control-char regex literals. */
function stripAnsiSequences(text: string): string {
  if (!text.includes('\u001b')) return text
  let out = ''
  let i = 0
  while (i < text.length) {
    if (text.charCodeAt(i) !== 0x1b) {
      out += text[i]!
      i++
      continue
    }
    const next = text[i + 1]
    if (next === '[') {
      // CSI sequence: ESC [ <params> <intermediates> <final 0x40..0x7E>
      i += 2
      while (i < text.length) {
        const c = text.charCodeAt(i)
        i++
        if (c >= 0x40 && c <= 0x7e) break
      }
      continue
    }
    if (next === ']') {
      // OSC sequence: ESC ] ... (BEL or ST)
      i += 2
      while (i < text.length) {
        const c = text.charCodeAt(i)
        if (c === 0x07) {
          i++
          break
        }
        if (c === 0x1b && text[i + 1] === '\\') {
          i += 2
          break
        }
        i++
      }
      continue
    }
    // 2-byte ESC sequence or lone ESC.
    i += next ? 2 : 1
  }
  return out
}

const CREDENTIAL_PATTERNS: readonly [RegExp, string][] = [
  [/\b(Authorization\s*:\s*(?:Bearer|Basic)\s+)\S+/gi, '$1[REDACTED]'],
  [/\b(Bearer\s+)[A-Za-z0-9._~+/=-]{12,}/g, '$1[REDACTED]'],
  [
    /((?:[A-Z0-9_]*?(?:API_KEY|ACCESS_TOKEN|AUTH_TOKEN|REFRESH_TOKEN|SECRET_KEY|CLIENT_SECRET|PRIVATE_KEY|PASSWORD|PASSWD|TOKEN))\s*[=:]\s*)(?:"[^"]*"|'[^']*'|[^\s;,]+)/gi,
    '$1[REDACTED]',
  ],
  [
    /(--(?:token|api-key|apikey|password|passwd|secret|auth)\s*(?:=|\s)\s*)(?:"[^"]*"|'[^']*'|[^\s]+)/gi,
    '$1[REDACTED]',
  ],
  [/(https?:\/\/[^/\s:@]+:)[^/\s@]+(@)/gi, '$1[REDACTED]$2'],
  [
    /\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b/g,
    '[REDACTED]',
  ],
  [/\b(?:AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,})\b/g, '[REDACTED]'],
]

export function sanitizeBoardText(text: string, multiline: boolean, maxChars: number): string {
  let clean = stripAnsiSequences(stripLoneSurrogates(text)).replace(/\r\n?/g, '\n')
  if (multiline) {
    clean = clean.replace(/\p{Cc}/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ''))
  } else {
    clean = clean
      .replace(/\p{Cc}+/gu, ' ')
      .replace(/\s+/g, ' ')
      .trim()
  }
  for (const [pattern, replacement] of CREDENTIAL_PATTERNS) {
    clean = clean.replace(pattern, replacement)
  }
  const chars = Array.from(clean)
  if (chars.length <= maxChars) return clean
  if (multiline) {
    // Keep the tail when clipping multiline output so latest log lines survive.
    return `…${chars.slice(chars.length - maxChars).join('')}`
  }
  return `${chars.slice(0, maxChars).join('').trimEnd()}…`
}

function isReadOnlyBotWorkSession(view: Pick<SessionView, 'origin' | 'bot'>): boolean {
  return view.origin === 'bot_work' && isBotWorkReadOnly(view)
}

function projectSchedule(
  schedule: BackgroundTaskSchedule | undefined,
): WireBoardTaskSchedule | undefined {
  if (!schedule || typeof schedule !== 'object') return undefined
  if (schedule.mode !== 'timer' && schedule.mode !== 'cron' && schedule.mode !== 'timeout') {
    return undefined
  }
  const fireAt =
    typeof schedule.fireAt === 'number' &&
    Number.isSafeInteger(schedule.fireAt) &&
    schedule.fireAt >= 0
      ? schedule.fireAt
      : undefined
  const durationSeconds =
    typeof schedule.durationSeconds === 'number' &&
    Number.isFinite(schedule.durationSeconds) &&
    schedule.durationSeconds >= 0
      ? Math.round(schedule.durationSeconds)
      : undefined
  const cron =
    typeof schedule.cron === 'string' && schedule.cron.trim()
      ? sanitizeBoardText(schedule.cron, false, 80)
      : undefined
  return {
    mode: schedule.mode,
    ...(fireAt !== undefined ? { fireAt } : {}),
    ...(durationSeconds !== undefined ? { durationSeconds } : {}),
    ...(cron ? { cron } : {}),
  }
}

function taskKindOf(task: BackgroundTaskView): WireBoardTaskKind {
  if (task.schedule?.mode === 'timer') return 'timer'
  if (task.schedule?.mode === 'cron') return 'cron'
  if (VALID_KINDS.has(task.kind)) return task.kind
  return 'other'
}

function isOutputAllowed(task: BackgroundTaskView): boolean {
  return backgroundTaskOutputReadable(task) && !task.schedule
}

function safeTimestamp(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

export function projectBackgroundTasks(
  sessionId: string,
  view: SessionView,
  options: { readOnly?: boolean; archived?: boolean } = {},
): { tasks: WireBoardTask[]; totalTasks: number; truncated: boolean } {
  const raw = Array.isArray(view.background) ? view.background : []
  const writeRestricted = options.readOnly === true || options.archived === true
  const seen = new Set<string>()
  const valid: WireBoardTask[] = []

  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    if (
      typeof item.id !== 'string' ||
      item.id.length === 0 ||
      item.id.length > MAX_TASK_ID_CHARS ||
      /\p{Cc}/u.test(item.id) ||
      /[\ud800-\udfff]/u.test(item.id) ||
      seen.has(item.id)
    ) {
      continue
    }
    if (!VALID_STATUSES.has(item.status)) continue
    seen.add(item.id)

    const rawCap = backgroundTaskStopCapability(item)
    const cap: BackgroundTaskStopCapability =
      writeRestricted || item.status !== 'running' || !VALID_CAPABILITIES.has(rawCap)
        ? 'none'
        : rawCap
    const outputReadable = isOutputAllowed(item)
    const title = sanitizeBoardText(
      typeof item.title === 'string' && item.title.trim() ? item.title : (item.command ?? item.id),
      false,
      MAX_TITLE_CHARS,
    )
    const command =
      typeof item.command === 'string' && item.command.trim()
        ? sanitizeBoardText(item.command, false, MAX_COMMAND_CHARS)
        : undefined
    const summary =
      typeof item.summary === 'string' && item.summary.trim()
        ? sanitizeBoardText(item.summary, false, MAX_SUMMARY_CHARS)
        : null
    const entryAnchor =
      typeof item.entryId === 'string' && item.entryId.trim()
        ? messageAnchor(sessionId, item.entryId)
        : undefined
    const schedule = projectSchedule(item.schedule)

    valid.push({
      id: item.id,
      kind: taskKindOf(item),
      title: title || item.id,
      ...(command ? { command } : {}),
      status: item.status,
      startedAt: safeTimestamp(item.startedAt),
      endedAt: item.endedAt === null ? null : safeTimestamp(item.endedAt),
      summary,
      ...(entryAnchor ? { entryAnchor } : {}),
      stopCapability: cap,
      outputReadable,
      ...(item.daemon === true ? { daemon: true } : {}),
      ...(schedule ? { schedule } : {}),
    })
  }

  valid.sort((a, b) => {
    const aLive = a.status === 'running' ? 0 : 1
    const bLive = b.status === 'running' ? 0 : 1
    if (aLive !== bLive) return aLive - bLive
    if (aLive === 0) return b.startedAt - a.startedAt
    return (b.endedAt ?? b.startedAt) - (a.endedAt ?? a.startedAt)
  })

  const truncated = valid.length > MAX_TASKS
  return {
    tasks: truncated ? valid.slice(0, MAX_TASKS) : valid,
    totalTasks: valid.length,
    truncated,
  }
}

function isNonNegSafeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function parseTaskLogResult(
  raw: unknown,
  beforeOffset?: number,
): {
  output: string
  startOffset: number
  endOffset: number
  totalBytes: number
  hasEarlier: boolean
} {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const { output, startOffset, endOffset, totalBytes, hasEarlier, logPath } = raw
  if (
    typeof output !== 'string' ||
    !isNonNegSafeInt(startOffset) ||
    !isNonNegSafeInt(endOffset) ||
    !isNonNegSafeInt(totalBytes) ||
    typeof hasEarlier !== 'boolean' ||
    (logPath !== undefined && logPath !== null && typeof logPath !== 'string')
  ) {
    throw new PreviewError('request_failed')
  }
  if (startOffset > endOffset || endOffset > totalBytes) {
    throw new PreviewError('request_failed')
  }
  if (beforeOffset !== undefined && endOffset > beforeOffset) {
    throw new PreviewError('request_failed')
  }
  return { output, startOffset, endOffset, totalBytes, hasEarlier }
}

function parseTaskOutputResult(raw: unknown): { output: string; truncated: boolean } {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  if (typeof raw.output !== 'string' || typeof raw.truncated !== 'boolean') {
    throw new PreviewError('request_failed')
  }
  return { output: raw.output, truncated: raw.truncated }
}

function truncatedPrefixMarker(locale: string): string {
  return locale.toLowerCase().startsWith('zh')
    ? '…（更早输出已被底层截断，无法继续加载）'
    : '… (earlier output truncated; cannot load further)'
}

function withTruncatedMarker(output: string, locale: string): string {
  const marker = truncatedPrefixMarker(locale)
  if (!output) return marker
  const prefix = `${marker}\n`
  const budget = Math.max(0, MAX_OUTPUT_CHARS - Array.from(prefix).length)
  const chars = Array.from(output)
  const tail = chars.length > budget ? chars.slice(chars.length - budget).join('') : output
  return `${prefix}${tail}`
}

function projectPullRequestRef(url: string, pr: PullRequest): WireGitHubRef {
  return {
    kind: 'pull',
    url,
    title: sanitizeBoardText(pr.title ?? '', false, MAX_TITLE_CHARS),
    number: pr.number,
    state: pr.state,
    head: sanitizeBoardText(pr.head ?? '', false, 120),
    base: sanitizeBoardText(pr.base ?? '', false, 120),
    additions: Math.max(0, Math.trunc(pr.additions ?? 0)),
    deletions: Math.max(0, Math.trunc(pr.deletions ?? 0)),
    checksState: pr.checks?.state ?? 'none',
    checksPassed: Math.max(0, Math.trunc(pr.checks?.passed ?? 0)),
    checksFailed: Math.max(0, Math.trunc(pr.checks?.failed ?? 0)),
    checksPending: Math.max(0, Math.trunc(pr.checks?.pending ?? 0)),
    review: pr.review ?? null,
    mergeable: pr.mergeable ?? 'unknown',
    autoFixEligible: isAutoFixEligible(pr),
    updatedAt: typeof pr.updatedAt === 'number' && Number.isFinite(pr.updatedAt) ? pr.updatedAt : 0,
  }
}

function projectIssueRef(url: string, issue: Issue): WireGitHubRef {
  const labels = Array.isArray(issue.labels)
    ? issue.labels
        .slice(0, 3)
        .map((l) => sanitizeBoardText(l?.name ?? '', false, 40))
        .filter((name) => name.length > 0)
    : []
  return {
    kind: 'issue',
    url,
    title: sanitizeBoardText(issue.title ?? '', false, MAX_TITLE_CHARS),
    number: issue.number,
    state: issue.state,
    labels,
    comments: Math.max(0, Math.trunc(issue.comments ?? 0)),
    closedByNumber: issue.closedBy?.number ?? null,
    updatedAt:
      typeof issue.closedAt === 'number' && Number.isFinite(issue.closedAt)
        ? issue.closedAt
        : typeof issue.createdAt === 'number' && Number.isFinite(issue.createdAt)
          ? issue.createdAt
          : 0,
  }
}

function projectStackRef(url: string, stack: PullRequestStack): WireGitHubRef {
  return {
    kind: 'stack',
    url,
    title: sanitizeBoardText(stack.title ?? '', false, MAX_TITLE_CHARS),
    number: stack.number,
    state: stack.state,
    base: stack.base ? sanitizeBoardText(stack.base, false, 120) : '',
    itemCount: Array.isArray(stack.pullRequests) ? stack.pullRequests.length : 0,
    updatedAt:
      typeof stack.updatedAt === 'number' && Number.isFinite(stack.updatedAt) ? stack.updatedAt : 0,
  }
}

function projectReferenceLookup(url: string, found: ReferenceLookup): WireGitHubRef {
  if (found.kind === 'pull') return projectPullRequestRef(url, found.pullRequest)
  if (found.kind === 'issue') return projectIssueRef(url, found.issue)
  if (found.kind === 'stack') return projectStackRef(url, found.stack)
  return {
    kind: 'unavailable',
    url,
    unavailableReason: found.reason,
  }
}

function projectAutoFixWatch(watch: AutoFixWatch): WireAutoFixWatch {
  return {
    prUrl: watch.prUrl,
    phase: watch.phase,
    summary: sanitizeAutoFixSummary(watch.summary, 160),
    haltReason: sanitizeAutoFixSummary(watch.haltReason, 160),
    failCount: Math.max(0, Math.trunc(watch.failCount ?? 0)),
    attemptCount: Math.max(0, Math.trunc(watch.attemptCount ?? 0)),
    updatedAt:
      typeof watch.updatedAt === 'number' && Number.isFinite(watch.updatedAt) ? watch.updatedAt : 0,
  }
}

export class BoardService {
  private readonly stopping = new Set<string>()
  private readonly cancellingSubagents = new Set<string>()
  private readonly prCache = new Map<string, PullRequest>()
  private readonly watchedByRow = new Map<number, { sessionId: string; urls: Set<string> }>()
  private closed = false

  constructor(private readonly context: ServiceContext) {}

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'git.reference') {
      if (event.found.kind === 'pull') {
        this.prCache.set(event.url, event.found.pullRequest)
      }
      const projected = projectReferenceLookup(event.url, event.found)
      for (const [rowId, entry] of this.watchedByRow.entries()) {
        if (!entry.urls.has(event.url)) continue
        try {
          if (this.context.session(rowId) !== entry.sessionId) continue
        } catch {
          continue
        }
        this.context.emit(rowId, {
          action: 'githubUpdate',
          reference: projected,
        })
      }
      return
    }
    if (event.type === 'autofix.changed') {
      const projected = projectAutoFixWatch(event.watch)
      for (const [rowId, entry] of this.watchedByRow.entries()) {
        if (!entry.urls.has(event.watch.prUrl)) continue
        try {
          if (this.context.session(rowId) !== entry.sessionId) continue
        } catch {
          continue
        }
        this.context.emit(rowId, {
          action: 'autofixUpdate',
          watch: projected,
        })
      }
    }
  }

  private async verifySubagentOwnership(
    parentSessionId: string,
    targetSessionId: string,
  ): Promise<boolean> {
    if (targetSessionId === parentSessionId) return false
    const visited = new Set<string>()
    let cursor: string | null = targetSessionId
    for (let depth = 0; depth < 8 && cursor; depth++) {
      const currentId: string = cursor
      if (visited.has(currentId)) return false
      visited.add(currentId)
      let parentId: string | null
      let archived: boolean
      try {
        const res: { summary: SessionSummary | null } | undefined = await this.context.port.request(
          'sessions.summary',
          { sessionId: currentId },
        )
        const summary: SessionSummary | null = res?.summary ?? null
        if (!summary || summary.id !== currentId) return false
        archived = summary.archivedAt != null
        parentId = summary.parentId ?? null
      } catch {
        const local = this.context.sessionDirectory.get(currentId)
        if (!local) return false
        archived = local.archivedAt != null
        parentId = local.parentId ?? null
      }
      if (depth === 0 && archived) return false
      if (parentId === parentSessionId) return true
      cursor = parentId
    }
    return false
  }

  async handle(id: number, token: number, data: unknown): Promise<WireBoardResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseRequestToken(token)
    const request = parseRequest(data)

    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }

    const summary = this.context.sessionDirectory.get(sessionId)
    const archived = summary?.archivedAt != null

    if (typeof this.context.recoverySession !== 'function') {
      throw new PreviewError('session_not_started')
    }
    const view = this.context.recoverySession(rowId)
    if (!view) {
      throw new PreviewError('session_not_started')
    }
    if (view.id !== sessionId) {
      throw new PreviewError('conflict')
    }

    const readOnlyBotWork = isReadOnlyBotWorkSession(view)

    if (request.action === 'list') {
      const projected = projectBackgroundTasks(sessionId, view, {
        readOnly: readOnlyBotWork,
        archived,
      })
      return { action: 'list', ...projected }
    }

    if (request.action === 'cancelSubagent') {
      if (archived) throw new PreviewError('session_closed')
      if (readOnlyBotWork) throw new PreviewError('operation_restricted')
      const ownsChild = await this.verifySubagentOwnership(sessionId, request.sessionId)
      if (!ownsChild) throw new PreviewError('operation_restricted')
      if (this.cancellingSubagents.has(request.sessionId)) {
        throw new PreviewError('session_busy')
      }
      this.cancellingSubagents.add(request.sessionId)
      try {
        await this.context.port.request('sessions.cancel', { sessionId: request.sessionId })
        return {
          action: 'cancelSubagent',
          sessionId: request.sessionId,
          requested: true,
        }
      } catch (error: unknown) {
        throw new PreviewError(mapHostError(error, 'request_failed'))
      } finally {
        this.cancellingSubagents.delete(request.sessionId)
      }
    }

    if (request.action === 'githubSync') {
      this.watchedByRow.set(rowId, { sessionId, urls: new Set(request.urls) })
      if (request.urls.length > 0) {
        await this.context.port
          .request('git.watchReferences', {
            urls: request.urls,
            boardUrls: request.urls,
            refresh: request.fresh,
          })
          .catch(() => {})
      }
      const references = await Promise.all(
        request.urls.map(async (url): Promise<WireGitHubRef> => {
          const match = GITHUB_REF_URL_RE.exec(url)
          const kind = match?.[3]
          try {
            if (kind === 'pull') {
              const pr = await this.context.port.request('git.pullRequest', {
                url,
                ...(request.fresh ? { fresh: true } : {}),
              })
              this.prCache.set(url, pr)
              return projectPullRequestRef(url, pr)
            }
            if (kind === 'issues') {
              const found = await this.context.port.request('git.issue', {
                url,
                ...(request.fresh ? { fresh: true } : {}),
              })
              if (found.kind === 'pull') {
                this.prCache.set(url, found.pullRequest)
                return projectPullRequestRef(url, found.pullRequest)
              }
              return projectIssueRef(url, found.issue)
            }
            const stack = await this.context.port.request('git.stack', {
              url,
              ...(request.fresh ? { fresh: true } : {}),
            })
            return projectReferenceLookup(url, stack)
          } catch {
            return { kind: 'unavailable', url, unavailableReason: 'unavailable' }
          }
        }),
      )
      const projectPath = view.projectPath || summary?.projectPath || ''
      let watches: WireAutoFixWatch[] = []
      if (projectPath && request.urls.length > 0) {
        try {
          const rawWatches = await this.context.port.request('autofix.snapshot', { projectPath })
          const urlSet = new Set(request.urls)
          watches = Array.isArray(rawWatches)
            ? rawWatches
                .filter((w) => w && typeof w.prUrl === 'string' && urlSet.has(w.prUrl))
                .map(projectAutoFixWatch)
            : []
        } catch {
          watches = []
        }
      }
      return { action: 'githubSync', references, watches }
    }

    if (request.action === 'autofixToggle') {
      if (archived) throw new PreviewError('session_closed')
      if (readOnlyBotWork) throw new PreviewError('operation_restricted')
      const projectPath = view.projectPath || summary?.projectPath || ''
      if (!projectPath) throw new PreviewError('operation_restricted')
      let pr = this.prCache.get(request.url)
      if (!pr) {
        try {
          pr = await this.context.port.request('git.pullRequest', { url: request.url })
          this.prCache.set(request.url, pr)
        } catch (error: unknown) {
          throw new PreviewError(mapHostError(error, 'request_failed'))
        }
      }
      if (request.enabled && !isAutoFixEligible(pr)) {
        throw new PreviewError('operation_restricted')
      }
      try {
        const watch = await this.context.port.request('autofix.toggle', {
          projectPath,
          pr,
          enabled: request.enabled,
        })
        return { action: 'autofixToggle', watch: projectAutoFixWatch(watch) }
      } catch (error: unknown) {
        throw new PreviewError(mapHostError(error, 'request_failed'))
      }
    }

    if (request.action === 'autofixRetry') {
      if (archived) throw new PreviewError('session_closed')
      if (readOnlyBotWork) throw new PreviewError('operation_restricted')
      try {
        const watch = await this.context.port.request('autofix.retry', { prUrl: request.url })
        return { action: 'autofixRetry', watch: projectAutoFixWatch(watch) }
      } catch (error: unknown) {
        throw new PreviewError(mapHostError(error, 'request_failed'))
      }
    }

    const background = Array.isArray(view.background) ? view.background : []
    const task = background.find((item) => item && item.id === request.taskId)
    if (!task) {
      throw new PreviewError('not_found')
    }

    if (request.action === 'output') {
      if (!isOutputAllowed(task)) {
        throw new PreviewError('operation_restricted')
      }
      try {
        let rawOutput: string
        let startOffset: number
        let endOffset: number
        let totalBytes: number
        let hasEarlier: boolean
        let truncatedUnpaginatable = false

        let rawTaskLog: unknown
        let useTaskOutputFallback = false
        try {
          rawTaskLog = await this.context.port.request('sessions.taskLog', {
            sessionId,
            taskId: task.id,
            maxBytes: request.maxBytes,
            ...(request.beforeOffset !== undefined ? { beforeOffset: request.beforeOffset } : {}),
          })
        } catch (error: unknown) {
          if (request.beforeOffset !== undefined || !isUnsupportedTaskLogError(error)) {
            throw error
          }
          useTaskOutputFallback = true
        }

        if (useTaskOutputFallback) {
          const rawFallback = await this.context.port.request('sessions.taskOutput', {
            sessionId,
            taskId: task.id,
          })
          const parsed = parseTaskOutputResult(rawFallback)
          rawOutput = parsed.output
          const bytes = Buffer.byteLength(rawOutput, 'utf8')
          startOffset = 0
          endOffset = bytes
          totalBytes = bytes
          hasEarlier = false
          truncatedUnpaginatable = parsed.truncated
        } else {
          const parsed = parseTaskLogResult(rawTaskLog, request.beforeOffset)
          rawOutput = parsed.output
          startOffset = parsed.startOffset
          endOffset = parsed.endOffset
          totalBytes = parsed.totalBytes
          hasEarlier = parsed.hasEarlier && parsed.startOffset > 0
          truncatedUnpaginatable = parsed.hasEarlier && parsed.startOffset === 0
        }

        let output = sanitizeBoardText(rawOutput, true, MAX_OUTPUT_CHARS)
        if (truncatedUnpaginatable) {
          output = withTruncatedMarker(output, this.context.locale())
        }
        return {
          action: 'output',
          taskId: task.id,
          output,
          startOffset,
          endOffset,
          totalBytes,
          hasEarlier,
          ...(request.beforeOffset !== undefined ? { beforeOffset: request.beforeOffset } : {}),
        }
      } catch (error: unknown) {
        throw new PreviewError(mapHostError(error, 'request_failed'))
      }
    }

    // action === 'stop'
    if (archived) {
      throw new PreviewError('session_closed')
    }
    if (readOnlyBotWork) {
      throw new PreviewError('operation_restricted')
    }
    if (task.status !== 'running') {
      throw new PreviewError('conflict')
    }
    const capability = backgroundTaskStopCapability(task)
    if (capability === 'none' || !VALID_CAPABILITIES.has(capability)) {
      throw new PreviewError('operation_restricted')
    }
    const key = `${sessionId}\0${task.id}`
    if (this.stopping.has(key)) {
      throw new PreviewError('session_busy')
    }
    this.stopping.add(key)
    try {
      await this.context.port.request('sessions.stopTask', {
        sessionId,
        taskId: task.id,
      })
      return {
        action: 'stop',
        taskId: task.id,
        capability,
        requested: true,
      }
    } catch (error: unknown) {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    } finally {
      this.stopping.delete(key)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.stopping.clear()
    this.cancellingSubagents.clear()
    this.prCache.clear()
    this.watchedByRow.clear()
  }
}
