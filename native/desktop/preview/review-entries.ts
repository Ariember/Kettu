// Strict whitelist projection of non-tool ThreadEntry approvals, artifacts, and milestones
// for GPUI --live mode. Never forwards raw entry payloads, absolute paths, credentials, or
// host-internal identifiers to the UI.
import { createHash } from 'node:crypto'
import {
  botDeliveryMerged,
  botDeliveryStuck,
  botDeliveryWaits,
  type BotDeliveryStep,
} from '@shared/bot-delivery'
import { botTargetAccessMigrationLevel } from '@shared/bot-grants'
import {
  BOT_CHANNEL_REPLY_CHARS,
  botAccessOfLevel,
  normalizeBotProjectPath,
  type BotGrant,
  type BotGrantLevel,
} from '@shared/bots'
import { LISTING_NOTES_CHARS } from '@shared/market-publish'
import type { McpSwitchTarget } from '@shared/mcp-switch'
import type { Schedule } from '@shared/routines'
import {
  FROM_HANDOFF_MAX_FILES,
  isMemoryStep,
  sessionReportFrom,
  type ArtifactEntry,
  type BotChangeEntry,
  type BotChannelReplyEntry,
  type BotDeliveryEntry,
  type BotDispatchEntry,
  type BotEventEntry,
  type BotHandoffEntry,
  type BotNoticeEntry,
  type BotReceiptEntry,
  type BotReceiptJob,
  type BotSshAccessEntry,
  type BotTargetAccessEntry,
  type BotWorkRequestEntry,
  type BrowserOriginEntry,
  type ComputerAppEntry,
  type ComputerSetupEntry,
  type ControlAskEntry,
  type DeviceAccessEntry,
  type ExtensionChangeEntry,
  type FileAccessEntry,
  type FromHandoff,
  type GitEntry,
  type MarketPublishEntry,
  type McpChangeEntry,
  type MemoryWriteEntry,
  type PluginDenialEntry,
  type ProblemReportEntry,
  type ProjectHooksEntry,
  type ProjectMcpEntry,
  type RemoteDelegationEntry,
  type RoutineCardFields,
  type RoutineChangeEntry,
  type SettingsChangeEntry,
  type SshAccessEntry,
  type SshAlertEntry,
  type SshExecEntry,
  type SurfaceAccessEntry,
  type TakeoverEntry,
  type TaskDeliveryEntry,
  type ThreadEntry,
} from '@shared/thread'
import {
  projectDecisionEntry,
  type WireDecisionVersion,
  type WireReviewOption,
} from './review-decisions'
import { projectGenUiEntry, type GenUiProjectHelpers, type WireGenUi } from './review-genui'

export type { WireDecisionVersion, WireReviewOption } from './review-decisions'
export type {
  WireGenUi,
  WireGenUiField,
  WireGenUiFieldKind,
  WireGenUiOption,
  WireGenUiSubmitAction,
} from './review-genui'

export interface WireSshAccessConfig {
  requestedLevel: 'read' | 'exec'
  defaultDuration: 15 | 30 | 0
  allowReadOnly: boolean
}

export interface WireSshExecConfig {
  phase: 'pending_exec' | 'canary_running' | 'pending_rollout' | 'rolling' | 'settled'
  canCanary: boolean
  defaultCanary: boolean
  canaryAlias: string
  targetAliases: string[]
  canaryFailed?: boolean
}

export interface WireBotTargetProject {
  index: number
  name: string
  existing?: boolean
  selected?: boolean
}

export interface WireBotTargetConfig {
  handoff?: boolean
  registerOnly?: boolean
  unregisterOnly?: boolean
  requestedLevel: BotGrantLevel
  canLowerToRead?: boolean
  canAllProjects?: boolean
  hasRequestedProject?: boolean
  canPromoteProject?: boolean
  isFolderMigration?: boolean
  migrationRaisesLevel?: boolean
  migrationTargetLevel?: 'read' | 'write'
  existingFolderLevel?: 'read' | 'write'
  projects?: WireBotTargetProject[]
}

export interface WireBotDeliveryCheck {
  name: string
  ok: boolean
  count?: number
}

export interface WireBotDeliveryStep {
  kind: BotDeliveryStep['kind']
  state: BotDeliveryStep['state']
  pr?: number
  passed?: number
  total?: number
  into?: string
}

export interface WireBotDeliveryConfig {
  base?: string
  waits?: boolean
  canHold?: boolean
  held?: boolean
  diffSummary?: string
  checks?: WireBotDeliveryCheck[]
  checksMs?: number
  steps?: WireBotDeliveryStep[]
  rule?: string
  noRule?: boolean
  stuckStep?: string
  stuckFailed?: boolean
}

export interface WireBotHandoffResultFile {
  index: number
  name: string
  bytes: number
  isImage: boolean
}

export interface WireBotHandoffResultConfig {
  botName: string
  title: string
  failed: boolean
  result?: string
  resultTruncated?: boolean
  tookMs: number
  files?: WireBotHandoffResultFile[]
}

export interface WireBotLink {
  key: string
  label: string
  meta?: string
  status?: string
  kind:
    | 'bot'
    | 'session'
    | 'copy_session'
    | 'edit_bot_create'
    | 'memory'
    | 'task'
    | 'artifact'
    | 'external_url'
    | 'file_deliverable'
    | 'save_workflow'
    | 'publish_workflow'
  clickable: boolean
}

export interface WireBotChannelReplyConfig {
  editable: boolean
  initialText: string
  maxChars: number
}

export interface WireWorkOption {
  id: string
  label: string
  kind: 'allow_once' | 'allow_always' | 'reject_once' | 'reject_always'
  description?: string
  preferred?: boolean
  note?: boolean
}

export interface WireWorkQuestionOption {
  label: string
  description?: string
}

export interface WireWorkQuestion {
  header: string
  question: string
  multiSelect: boolean
  options: WireWorkQuestionOption[]
  allowsText: boolean
  secret: boolean
}

export interface WireWorkFormChoice {
  value: string
  label: string
}

export interface WireWorkFormField {
  key: string
  title: string
  description?: string
  required: boolean
  fieldType: 'text' | 'number' | 'integer' | 'boolean' | 'choice' | 'choices'
  format?: string
  choices?: WireWorkFormChoice[]
  defaultText?: string
  defaultBool?: boolean
  defaultChoices?: string[]
  min?: number
  max?: number
  minLength?: number
  maxLength?: number
  minItems?: number
  maxItems?: number
}

export interface WireWorkElicitation {
  kind: 'form' | 'url'
  server: string
  message: string
  fields?: WireWorkFormField[]
  origin?: string
  canOpen?: boolean
}

export interface WireFileAccessConfig {
  source: 'tool' | 'fallback'
  access: 'read' | 'write'
  canPickFile: boolean
  canOpenSettings: boolean
  canReopen: boolean
  isMacOs: boolean
}

export interface WireMarketPublishConfig {
  action: 'publish' | 'unlist' | 'delete'
  canChooseVisibility?: boolean
  defaultVisibility: 'public' | 'link' | 'private'
  initialNotes?: string
  suggestedHandle?: string
  maxNotesChars: number
}

export type WireProjectMcpItemKind =
  'server' | 'hook' | 'plugin' | 'command' | 'env' | 'provider' | 'setting'

export interface WireProjectMcpItem {
  kind: WireProjectMcpItemKind
  name: string
  target?: string
}

export interface WireProjectMcpConfig {
  mode: 'mcp' | 'settings' | 'instructions' | 'folder_trust' | 'notice'
  decision: 'use' | 'all' | 'skip' | 'timeout' | null
  files: string[]
  items: WireProjectMcpItem[]
  selfRun?: string[]
  deviceName?: string
}

export type WireReviewKind =
  | 'genui'
  | 'decision'
  | 'settings_change'
  | 'memory'
  | 'routine_change'
  | 'bot_change'
  | 'project_mcp'
  | 'mcp_change'
  | 'extension_change'
  | 'artifact'
  | 'control_ask'
  | 'surface_access'
  | 'device_access'
  | 'computer_app'
  | 'computer_setup'
  | 'browser_origin'
  | 'file_access'
  | 'problem_report'
  | 'project_hooks'
  | 'bot_target_access'
  | 'bot_ssh_access'
  | 'ssh_access'
  | 'ssh_exec'
  | 'ssh_alert'
  | 'market_publish'
  | 'bot_channel_reply'
  | 'bot_delivery'
  | 'bot_work_request'
  | 'git'
  | 'takeover'
  | 'task_delivery'
  | 'bot_handoff'
  | 'bot_handoff_result'
  | 'bot_dispatch'
  | 'bot_receipt'
  | 'bot_notice'
  | 'bot_event'
  | 'remote_delegation'
  | 'plugin_denial'

export type WireReviewStatus =
  'pending' | 'applied' | 'undone' | 'declined' | 'expired' | 'ended' | 'failed' | 'info'

export type WireReviewRisk = 'info' | 'caution' | 'high'

export type WireReviewDecision =
  | 'pick'
  | 'revise'
  | 'none'
  | 'save'
  | 'submit'
  | 'dismiss'
  | 'change'
  | 'keep'
  | 'remember'
  | 'skip'
  | 'confirm'
  | 'decline'
  | 'stop'
  | 'use'
  | 'all'
  | 'undo'
  | 'open'

export type WireReviewUnsupported = 'unsupported_kind' | 'incomplete_scope' | 'legacy_closed'

export interface WireReviewAction {
  id: WireReviewDecision
  style: 'primary' | 'secondary' | 'danger'
}

export interface WireReviewRow {
  label: string
  value: string
  oid?: string
  before?: string
  warning?: string
  mono?: boolean
}

export interface WireReview {
  kind: WireReviewKind
  status: WireReviewStatus
  digest: string
  risk: WireReviewRisk
  op?: string
  gitCommitCount?: number
  version?: number
  summary?: string
  rows: WireReviewRow[]
  options?: WireReviewOption[]
  decisionVersions?: WireDecisionVersion[]
  genui?: WireGenUi
  sshAccess?: WireSshAccessConfig
  sshExec?: WireSshExecConfig
  botTarget?: WireBotTargetConfig
  botChannelReply?: WireBotChannelReplyConfig
  botDelivery?: WireBotDeliveryConfig
  botHandoffResult?: WireBotHandoffResultConfig
  botLinks?: WireBotLink[]
  workOptions?: WireWorkOption[]
  workQuestions?: WireWorkQuestion[]
  workElicitation?: WireWorkElicitation
  fileAccess?: WireFileAccessConfig
  marketPublish?: WireMarketPublishConfig
  projectMcp?: WireProjectMcpConfig
  artifact?: { key: string; version: number | null; writes: number }
  memory?: { layer: MemoryWriteEntry['layer']; title: string; step: boolean }
  preview?: string
  warning?: string
  actions: WireReviewAction[]
  unsupported?: WireReviewUnsupported
}

export interface ProjectedReviewEntry {
  title: string
  body: string
  review: WireReview
}

const MAX_TITLE_CHARS = 160
const MAX_SUMMARY_CHARS = 240
const MAX_LABEL_CHARS = 80
const MAX_VALUE_CHARS = 320
const MAX_WARNING_CHARS = 260
const MAX_PREVIEW_CHARS = 2_400
const MAX_MEMORY_PREVIEW_CHARS = 8_000
const MAX_SSH_COMMAND_CHARS = 8_000
const MAX_CHANNEL_PREVIEW_CHARS = 8_000
const MAX_SCOPE_ITEMS = 16
const MAX_BOT_PROJECTS = 32
const MAX_PROJECT_MCP_ITEMS = 20
const MAX_PROJECT_FILES = 10

const SECRET_RE =
  /(?:Bearer\s+[A-Za-z0-9._~+/=-]{8,}|(?:sk|pk|ghp|gho|ghu|ghs|ghr|glpat|xox[baprs])-[A-Za-z0-9_-]{8,}|--(?:api[-_]?key|token|secret|password|passwd|auth)\s+\S+|(?:\b(?:api[_-]?key|token|secret|password|passwd|auth|credential)\s*[:=]\s*)(?:"[^"]*"|'[^']*'|\S+))/gi

const URL_CREDS_RE = /\b(https?:\/\/)([^/\s@]+)@/gi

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

function clipChars(text: string, maxChars: number): string {
  const chars = Array.from(text)
  if (chars.length <= maxChars) return text
  return `${chars.slice(0, maxChars).join('').trimEnd()}…`
}

function maskSecrets(text: string): string {
  return text.replace(URL_CREDS_RE, '$1[redacted]@').replace(SECRET_RE, (match) => {
    if (match.startsWith('--')) {
      const sp = match.search(/\s/)
      return sp > 0 ? `${match.slice(0, sp)} [redacted]` : '[redacted]'
    }
    const eq = match.search(/[:=]/)
    if (eq > 0 && /^(?:api|token|secret|pass|auth|cred)/i.test(match)) {
      return `${match.slice(0, eq + 1)}[redacted]`
    }
    return '[redacted]'
  })
}

function sanitizeLine(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const clean = maskSecrets(
    stripLoneSurrogates(value)
      .replace(/\p{Cc}+/gu, ' ')
      .replace(/\s+/g, ' ')
      .trim(),
  )
  return clean ? clipChars(clean, maxChars) : ''
}

function sanitizeMultiline(value: unknown, maxChars: number): { text: string; truncated: boolean } {
  if (typeof value !== 'string') return { text: '', truncated: false }
  const clean = maskSecrets(
    stripLoneSurrogates(value)
      .replace(/\r\n?/g, '\n')
      .replace(/\p{Cc}/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ''))
      .trim(),
  )
  if (!clean) return { text: '', truncated: false }
  const chars = Array.from(clean)
  if (chars.length <= maxChars) return { text: clean, truncated: false }
  return { text: `${chars.slice(0, maxChars).join('').trimEnd()}…`, truncated: true }
}

function safePathBasename(raw: unknown): string {
  if (typeof raw !== 'string') return ''
  const trimmed = stripLoneSurrogates(raw)
    .replace(/\p{Cc}+/gu, '')
    .trim()
    .replace(/[\\/]+$/, '')
  if (!trimmed) return ''
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  const base = sep >= 0 ? trimmed.slice(sep + 1) : trimmed
  return sanitizeLine(base || trimmed, MAX_LABEL_CHARS)
}

function safeRelativeFile(raw: unknown): string {
  if (typeof raw !== 'string') return ''
  const clean = stripLoneSurrogates(raw)
    .replace(/\p{Cc}+/gu, '')
    .trim()
    .replaceAll('\\', '/')
  if (!clean) return ''
  // Reject absolute paths, drive prefixes, home paths, or parent traversals; reduce to basename.
  if (
    clean.startsWith('/') ||
    clean.startsWith('~') ||
    /^[A-Za-z]:/.test(clean) ||
    clean.split('/').some((seg) => seg === '..')
  ) {
    return safePathBasename(clean)
  }
  return sanitizeLine(clean, MAX_VALUE_CHARS)
}

function sanitizeUrl(raw: unknown): string {
  if (typeof raw !== 'string') return ''
  const trimmed = stripLoneSurrogates(raw).trim()
  if (!trimmed) return ''
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return sanitizeLine(trimmed, MAX_VALUE_CHARS)
    }
    const host = parsed.host
    const pathname = parsed.pathname === '/' ? '' : parsed.pathname
    return sanitizeLine(`${parsed.protocol}//${host}${pathname}`, MAX_VALUE_CHARS)
  } catch {
    return sanitizeLine(trimmed, MAX_VALUE_CHARS)
  }
}

function sanitizeCommandOrTarget(raw: unknown): string {
  if (typeof raw !== 'string') return ''
  const trimmed = stripLoneSurrogates(raw).trim()
  if (/^https?:\/\//i.test(trimmed)) return sanitizeUrl(trimmed)
  // Mask obvious absolute home/user paths inside command lines without breaking command visibility.
  const withoutAbs = trimmed.replace(
    /(?:[A-Za-z]:\\|\/(?:Users|home|root|var|tmp|etc|opt|mnt)\/)[^\s"'`]+/g,
    (segment) => {
      const base = safePathBasename(segment)
      return base ? `<path>/${base}` : '<path>'
    },
  )
  return sanitizeLine(withoutAbs, MAX_VALUE_CHARS)
}

function computeDigest(payload: unknown): string {
  return createHash('sha256').update(JSON.stringify(payload)).digest('hex')
}

function buildBody(review: WireReview): string {
  const lines: string[] = []
  if (review.summary) lines.push(review.summary)
  for (const row of review.rows) {
    const val = row.before !== undefined ? `${row.before} -> ${row.value}` : row.value
    lines.push(`${row.label}: ${val}`)
  }
  if (review.warning) lines.push(review.warning)
  return lines.join('\n')
}

function pushRow(
  rows: WireReviewRow[],
  label: string,
  value: string,
  extra?: { before?: string; warning?: string; mono?: boolean },
): void {
  const cleanLabel = sanitizeLine(label, MAX_LABEL_CHARS)
  const cleanValue = sanitizeLine(value, MAX_VALUE_CHARS)
  if (!cleanLabel || !cleanValue) return
  const row: WireReviewRow = { label: cleanLabel, value: cleanValue }
  if (extra?.before !== undefined) {
    const before = sanitizeLine(extra.before, MAX_VALUE_CHARS)
    if (before) row.before = before
  }
  if (extra?.warning) {
    const warn = sanitizeLine(extra.warning, MAX_WARNING_CHARS)
    if (warn) row.warning = warn
  }
  if (extra?.mono) row.mono = true
  rows.push(row)
}

function formatSchedule(schedule: Schedule): string {
  switch (schedule.kind) {
    case 'once':
      return schedule.timeZone ? `${schedule.at} (${schedule.timeZone})` : schedule.at
    case 'every':
      return `Every ${schedule.minutes} min`
    case 'weekly': {
      const days = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']
      const list = schedule.days
        .filter((d) => Number.isInteger(d) && d >= 0 && d <= 6)
        .map((d) => days[d]!)
        .join(', ')
      const base = `${list || 'Weekly'} at ${schedule.time}`
      return schedule.timeZone ? `${base} (${schedule.timeZone})` : base
    }
    case 'cron':
      return schedule.timeZone
        ? `${schedule.expression} (${schedule.timeZone})`
        : schedule.expression
  }
}

function formatGrant(grant: BotGrant): string {
  switch (grant.kind) {
    case 'project': {
      const place = sanitizeLine(grant.name || safePathBasename(grant.path), MAX_LABEL_CHARS)
      const host = grant.hostName ? `${sanitizeLine(grant.hostName, 40)} · ` : ''
      return `${host}${place || 'project'} (${grant.level})`
    }
    case 'folder': {
      const place = sanitizeLine(grant.name || safePathBasename(grant.path), MAX_LABEL_CHARS)
      const host = grant.hostName ? `${sanitizeLine(grant.hostName, 40)} · ` : ''
      return `${host}folder:${place || 'folder'} (${grant.level})`
    }
    case 'computer': {
      const host = sanitizeLine(grant.hostName || 'This computer', 40)
      return `computer:${host} (${grant.level})`
    }
    case 'ssh': {
      const alias = sanitizeLine(grant.name || 'SSH server', 40)
      return `ssh:${alias} (${grant.level})`
    }
    case 'mcp_tool': {
      const server = sanitizeLine(grant.server, 40)
      const tool = sanitizeLine(grant.tool, 40)
      return `mcp:${server}/${tool}`
    }
  }
}

function formatMcpSwitchTarget(target: McpSwitchTarget): string {
  switch (target.kind) {
    case 'server':
      return 'Whole server'
    case 'agent':
      return `Agent ${sanitizeLine(target.agentId, 40)}`
    case 'project':
      return `Project ${safePathBasename(target.path) || 'project'}`
    case 'tool':
      return `Tool ${sanitizeLine(target.tool, 60)}`
  }
}

function projectSettingsChange(entry: SettingsChangeEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const items = Array.isArray(entry.items) ? entry.items : []
  const rows: WireReviewRow[] = []
  let incomplete = items.length === 0 || items.length > MAX_SCOPE_ITEMS
  let hasWarning = false

  for (const item of items.slice(0, MAX_SCOPE_ITEMS)) {
    const place = sanitizeLine(item.place, 60)
    const name = sanitizeLine(item.name, 60)
    const rawFrom = typeof item.from?.text === 'string' ? item.from.text.trim() : ''
    const rawTo = typeof item.to?.text === 'string' ? item.to.text.trim() : ''
    const fromText = sanitizeLine(rawFrom, MAX_VALUE_CHARS)
    const toText = sanitizeLine(rawTo, MAX_VALUE_CHARS)
    if (
      !name ||
      !fromText ||
      !toText ||
      Array.from(rawFrom).length > MAX_VALUE_CHARS ||
      Array.from(rawTo).length > MAX_VALUE_CHARS
    ) {
      incomplete = true
      continue
    }
    const warn = item.warning ? sanitizeLine(item.warning, MAX_WARNING_CHARS) : undefined
    if (warn) hasWarning = true
    pushRow(rows, place ? `${place} › ${name}` : name, toText, {
      before: fromText,
      warning: warn,
    })
  }

  let status: WireReviewStatus = 'pending'
  if (entry.outcome) {
    switch (entry.outcome.kind) {
      case 'changed':
        status = entry.outcome.undone ? 'undone' : 'applied'
        break
      case 'declined':
        status = 'declined'
        break
      case 'expired':
        status = 'expired'
        break
      case 'ended':
        status = 'ended'
        break
      case 'failed':
        status = 'failed'
        break
    }
  }

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'change', style: 'primary' })
    }
    actions.push({ id: 'keep', style: 'secondary' })
  } else if (entry.outcome?.kind === 'changed' && !entry.outcome.undone && !entry.outcome.stale) {
    actions.push({ id: 'undo', style: 'secondary' })
  }

  const summary =
    entry.outcome?.kind === 'failed'
      ? sanitizeLine(entry.outcome.message, MAX_SUMMARY_CHARS)
      : `${items.length} setting${items.length === 1 ? '' : 's'}`

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    asked: entry.asked,
    outcome: entry.outcome,
    items: items.map((i) => ({
      id: i.id,
      from: i.from?.value,
      to: i.to?.value,
      warning: i.warning ?? null,
    })),
  })

  const review: WireReview = {
    kind: 'settings_change',
    status,
    digest,
    risk: hasWarning ? 'high' : pending ? 'caution' : 'info',
    op: 'change',
    summary,
    rows,
    ...(hasWarning
      ? { warning: 'Includes sensitive setting changes that always ask before taking effect.' }
      : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  const title =
    items.length === 1 && rows[0]
      ? `Settings · ${rows[0].label}`
      : `Settings change (${items.length})`
  return { title: sanitizeLine(title, MAX_TITLE_CHARS), body: buildBody(review), review }
}

function projectMemory(entry: MemoryWriteEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  const layerLabel = entry.layer === 'global' ? 'Global' : entry.layer === 'bot' ? 'Bot' : 'Project'
  pushRow(rows, 'Layer', layerLabel)
  pushRow(rows, 'Action', entry.action)
  const itemTitle = sanitizeLine(entry.draft?.title ?? entry.title, MAX_VALUE_CHARS)
  if (itemTitle) pushRow(rows, 'Entry', itemTitle)
  const desc = entry.draft?.description
    ? sanitizeLine(entry.draft.description, MAX_VALUE_CHARS)
    : ''
  if (desc) pushRow(rows, 'When it matters', desc)

  const bodyRes = entry.draft?.body
    ? sanitizeMultiline(entry.draft.body, MAX_MEMORY_PREVIEW_CHARS)
    : { text: '', truncated: false }

  const pending = entry.status === 'proposed'
  let incomplete = false
  if (pending) {
    if (entry.action === 'forget') {
      if (!itemTitle) incomplete = true
    } else if (!entry.draft || !itemTitle || bodyRes.truncated) {
      incomplete = true
    }
  }

  let status: WireReviewStatus
  switch (entry.status) {
    case 'proposed':
      status = 'pending'
      break
    case 'written':
    case 'accepted':
      status = 'applied'
      break
    case 'undone':
      status = 'undone'
      break
    case 'declined':
      status = 'declined'
      break
  }

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({
        id: 'remember',
        style: entry.action === 'forget' ? 'danger' : 'primary',
      })
    }
    actions.push({ id: 'skip', style: 'secondary' })
  } else if (entry.status === 'written' && entry.undo !== null) {
    actions.push({ id: 'undo', style: 'secondary' })
  }

  const memoryId =
    typeof entry.memoryId === 'string' && entry.memoryId.trim().length > 0
      ? entry.memoryId.trim()
      : null
  const entryExists =
    entry.action === 'forget'
      ? entry.status === 'undone'
      : entry.status === 'written' || entry.status === 'accepted'
  const botLinks: WireBotLink[] = []
  if (entryExists && (entry.layer === 'bot' || memoryId !== null)) {
    botLinks.push({
      key: 'open_memory',
      kind: 'memory',
      label: itemTitle || layerLabel,
      meta: layerLabel,
      clickable: true,
    })
  }

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    layer: entry.layer,
    action: entry.action,
    status: entry.status,
    hasUndo: entry.undo !== null,
    memoryId,
    title: entry.title,
    draft: entry.draft
      ? {
          title: entry.draft.title,
          description: entry.draft.description,
          body: entry.draft.body,
        }
      : null,
  })

  const review: WireReview = {
    kind: 'memory',
    status,
    digest,
    risk: pending
      ? entry.layer === 'global' || entry.action === 'forget'
        ? 'high'
        : 'caution'
      : 'info',
    op: entry.action,
    memory: { layer: entry.layer, title: itemTitle, step: isMemoryStep(entry) },
    summary: `${layerLabel} memory · ${itemTitle || entry.action}`,
    rows,
    ...(bodyRes.text ? { preview: bodyRes.text } : {}),
    ...(pending && entry.layer === 'global'
      ? { warning: 'Global memory applies across all projects.' }
      : {}),
    actions,
    ...(botLinks.length > 0 ? { botLinks } : {}),
    ...(unsupported ? { unsupported } : {}),
  }

  return {
    title: sanitizeLine(`Memory · ${itemTitle || entry.action}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function routineProjectLabel(routine: RoutineCardFields): string {
  if (routine.projectPath === null) {
    return routine.botName ? `${sanitizeLine(routine.botName, 40)} workspace` : 'Routine folder'
  }
  return safePathBasename(routine.projectPath) || 'Project'
}

function routineScopeLabel(routine: RoutineCardFields): string {
  const web = routine.scope.web ? 'web allowed' : 'no web'
  const mode = routine.permissionMode ? ` · mode:${routine.permissionMode}` : ''
  const subs = routine.allowSubsessions ? ' · sub-sessions' : ''
  return `${routine.scope.level} · ${web}${mode}${subs}`
}

function projectRoutineChange(entry: RoutineChangeEntry): ProjectedReviewEntry {
  const { routine, before } = entry
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  const name = sanitizeLine(routine.name, MAX_VALUE_CHARS)
  let incomplete = !name

  pushRow(rows, 'Routine', name || '(unnamed)', {
    before: before && before.name !== routine.name ? before.name : undefined,
  })
  if (routine.botName || routine.botHandle) {
    const botLabel = routine.botHandle
      ? `${sanitizeLine(routine.botName || routine.botHandle, 40)} (@${sanitizeLine(routine.botHandle, 40)})`
      : sanitizeLine(routine.botName, 60)
    pushRow(rows, 'Bot', botLabel)
  }
  const sched = formatSchedule(routine.schedule)
  const prevSched = before ? formatSchedule(before.schedule) : undefined
  if (!before || prevSched !== sched) {
    pushRow(rows, 'Schedule', sched, { before: prevSched !== sched ? prevSched : undefined })
  }
  const proj = routineProjectLabel(routine)
  const prevProj = before ? routineProjectLabel(before) : undefined
  if (!before || prevProj !== proj) {
    pushRow(rows, 'Project', proj, { before: prevProj !== proj ? prevProj : undefined })
  }
  const agent = [routine.agentId, routine.model, routine.effort].filter(Boolean).join(' · ')
  const prevAgent = before
    ? [before.agentId, before.model, before.effort].filter(Boolean).join(' · ')
    : undefined
  if (!before || prevAgent !== agent) {
    pushRow(rows, 'Agent', agent, { before: prevAgent !== agent ? prevAgent : undefined })
  }
  const scope = routineScopeLabel(routine)
  const prevScope = before ? routineScopeLabel(before) : undefined
  const fullAccess = routine.permissionMode === 'full-access'
  if (!before || prevScope !== scope) {
    pushRow(rows, 'Permissions', scope, {
      before: prevScope !== scope ? prevScope : undefined,
      warning: fullAccess ? 'Full access runs without per-tool approval.' : undefined,
    })
  }
  const readRoots = routine.readRoots ?? []
  if (readRoots.length > MAX_SCOPE_ITEMS) {
    incomplete = true
  } else if (readRoots.length > 0) {
    pushRow(
      rows,
      'Extra read folders',
      readRoots.map((p) => safePathBasename(p) || 'folder').join(', '),
    )
  }
  if (before && before.enabled !== routine.enabled) {
    pushRow(rows, 'Enabled', routine.enabled ? 'On' : 'Off', {
      before: before.enabled ? 'On' : 'Off',
    })
  }
  pushRow(rows, 'Time limit', `${routine.timeLimitMinutes} min`)
  if (entry.action === 'delete' && entry.sessions !== null && entry.sessions > 0) {
    pushRow(rows, 'Run sessions deleted', String(entry.sessions))
  }

  const showPrompt =
    entry.action === 'create' ||
    entry.action === 'run' ||
    (before !== null && before.prompt !== routine.prompt)
  const promptPreview = showPrompt
    ? sanitizeMultiline(routine.prompt, MAX_PREVIEW_CHARS)
    : { text: '', truncated: false }
  if (pending && promptPreview.truncated) incomplete = true

  let status: WireReviewStatus = 'pending'
  if (entry.outcome) {
    switch (entry.outcome.kind) {
      case 'done':
        status = 'applied'
        break
      case 'declined':
        status = 'declined'
        break
      case 'expired':
        status = 'expired'
        break
      case 'ended':
        status = 'ended'
        break
      case 'failed':
        status = 'failed'
        break
    }
  }

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({
        id: 'confirm',
        style: entry.action === 'delete' ? 'danger' : 'primary',
      })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  }

  const warning =
    entry.action === 'delete'
      ? 'Deleting a routine removes its schedule and recorded run sessions.'
      : fullAccess || routine.scope.level === 'commands'
        ? 'Scheduled runs can execute commands automatically under this permission scope.'
        : undefined

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    action: entry.action,
    routineId: entry.routineId,
    routine,
    before,
    sessions: entry.sessions,
    outcome: entry.outcome,
  })

  const review: WireReview = {
    kind: 'routine_change',
    status,
    digest,
    risk:
      pending && (entry.action === 'delete' || fullAccess || routine.scope.level === 'commands')
        ? 'high'
        : pending
          ? 'caution'
          : 'info',
    op: entry.action,
    summary:
      entry.outcome?.kind === 'failed'
        ? sanitizeLine(entry.outcome.message, MAX_SUMMARY_CHARS)
        : `${entry.action} · ${name || 'Routine'}`,
    rows,
    ...(promptPreview.text ? { preview: promptPreview.text } : {}),
    ...(warning ? { warning } : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return {
    title: sanitizeLine(`Routine · ${entry.action} ${name}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotChange(entry: BotChangeEntry): ProjectedReviewEntry {
  const { bot, before } = entry
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  const name = sanitizeLine(bot.name, 80)
  const handle = sanitizeLine(bot.handle, 60)
  let incomplete = !name

  pushRow(rows, 'Bot', handle ? `${name} (@${handle})` : name || '(unnamed)', {
    before:
      before && (before.name !== bot.name || before.handle !== bot.handle)
        ? `${before.name} (@${before.handle})`
        : undefined,
  })
  const agent = [bot.agentId, bot.model, bot.effort].filter(Boolean).join(' · ')
  const prevAgent = before
    ? [before.agentId, before.model, before.effort].filter(Boolean).join(' · ')
    : undefined
  if (!before || prevAgent !== agent) {
    pushRow(rows, 'Agent', agent, { before: prevAgent !== agent ? prevAgent : undefined })
  }

  const grants = bot.grants ?? []
  const wider = new Set(entry.proposer?.widerGrantIndices ?? [])
  const legacyHosts = bot.authorizedHosts ?? []
  const legacyTargets = bot.targets ?? []
  if (
    grants.length > MAX_SCOPE_ITEMS ||
    (grants.length === 0 && (legacyHosts.length > 0 || legacyTargets.length > 0))
  ) {
    incomplete = true
  } else {
    for (let i = 0; i < grants.length; i++) {
      const grant = grants[i]!
      pushRow(rows, 'Grant', formatGrant(grant), {
        warning: wider.has(i) ? 'Broader than the proposing Bot’s own grants.' : undefined,
      })
    }
  }

  if (entry.action === 'delete' && entry.sessions !== null) {
    pushRow(rows, 'Work sessions kept', String(entry.sessions))
  }

  const roleChanged =
    entry.action === 'role_edit' ||
    entry.action === 'create' ||
    (before !== null && (before.roleMarkdown ?? '') !== (bot.roleMarkdown ?? ''))
  const rolePreview =
    roleChanged && bot.roleMarkdown
      ? sanitizeMultiline(bot.roleMarkdown, MAX_PREVIEW_CHARS)
      : { text: '', truncated: false }
  if (roleChanged && bot.roleMarkdown) {
    const lineCount = bot.roleMarkdown.split('\n').length
    pushRow(rows, 'Role file', `${lineCount} line${lineCount === 1 ? '' : 's'}`)
  }

  const botLinks: WireBotLink[] = []
  if (pending && entry.action === 'create') {
    botLinks.push({
      key: 'edit_create',
      label: 'Edit first',
      kind: 'edit_bot_create',
      clickable: true,
    })
  }
  const canOpenBot =
    (pending && entry.action !== 'create' && Boolean(entry.botId)) ||
    (entry.outcome?.kind === 'done' &&
      entry.action !== 'delete' &&
      Boolean(entry.outcome.botId || entry.botId))
  if (canOpenBot) {
    botLinks.push({
      key: 'open_bot',
      label: sanitizeLine(name, MAX_LABEL_CHARS) || 'Open Bot',
      kind: 'bot',
      clickable: true,
    })
  }

  let status: WireReviewStatus = 'pending'
  if (entry.outcome) {
    switch (entry.outcome.kind) {
      case 'done':
        status = 'applied'
        break
      case 'declined':
        status = 'declined'
        break
      case 'expired':
        status = 'expired'
        break
      case 'ended':
        status = 'ended'
        break
      case 'failed':
        status = 'failed'
        break
    }
  }

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({
        id: 'confirm',
        style: entry.action === 'delete' ? 'danger' : 'primary',
      })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  }

  const warning =
    entry.action === 'delete'
      ? 'Deleting removes the Bot definition, memory and space (project work sessions are kept).'
      : wider.size > 0
        ? 'Proposed grants exceed the proposing Bot’s current permissions.'
        : undefined

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    action: entry.action,
    botId: entry.botId,
    bot,
    before,
    sessions: entry.sessions,
    outcome: entry.outcome,
  })

  const review: WireReview = {
    kind: 'bot_change',
    status,
    digest,
    risk:
      pending && (entry.action === 'delete' || wider.size > 0 || grants.length > 0)
        ? 'high'
        : pending
          ? 'caution'
          : 'info',
    op: entry.action,
    summary:
      entry.outcome?.kind === 'failed'
        ? sanitizeLine(entry.outcome.message, MAX_SUMMARY_CHARS)
        : `${entry.action} · ${name || 'Bot'}`,
    rows,
    ...(rolePreview.text ? { preview: rolePreview.text } : {}),
    ...(botLinks.length > 0 ? { botLinks } : {}),
    ...(warning ? { warning } : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return {
    title: sanitizeLine(`Bot · ${entry.action} ${name}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectProjectMcp(entry: ProjectMcpEntry): ProjectedReviewEntry {
  const servers = Array.isArray(entry.servers) ? entry.servers : []
  const items = Array.isArray(entry.items) ? entry.items : []
  const files = Array.isArray(entry.files) ? entry.files : []
  const rows: WireReviewRow[] = []
  const sanitizedFiles = files
    .slice(0, MAX_PROJECT_FILES)
    .map((f) => safeRelativeFile(f))
    .filter(Boolean)

  if (sanitizedFiles.length > 0) {
    pushRow(rows, 'Config files', sanitizedFiles.join(', '), { mono: true })
  }

  const totalCount = servers.length + items.length
  let incomplete =
    !entry.notice &&
    ((!entry.folderTrust && totalCount === 0) ||
      totalCount > MAX_PROJECT_MCP_ITEMS ||
      files.length > MAX_PROJECT_FILES)

  const structuredItems: WireProjectMcpItem[] = []
  for (const server of servers.slice(0, MAX_PROJECT_MCP_ITEMS)) {
    const name = sanitizeLine(server.name, MAX_LABEL_CHARS)
    const target = sanitizeCommandOrTarget(server.target)
    if (!name) {
      incomplete = true
      continue
    }
    pushRow(rows, `MCP · ${name}`, target || name, { mono: true })
    structuredItems.push({ kind: 'server', name, ...(target ? { target } : {}) })
  }

  const remaining = Math.max(0, MAX_PROJECT_MCP_ITEMS - servers.length)
  for (const item of items.slice(0, remaining)) {
    const target =
      item.kind === 'env'
        ? sanitizeLine(item.target, MAX_VALUE_CHARS)
        : sanitizeCommandOrTarget(item.target)
    if (!target) {
      incomplete = true
      continue
    }
    pushRow(rows, item.kind, target, { mono: true })
    structuredItems.push({ kind: item.kind, name: target })
  }

  const sanitizedSelfRun = Array.isArray(entry.selfRun)
    ? entry.selfRun.map((s) => sanitizeLine(s, 60)).filter(Boolean)
    : []
  if (sanitizedSelfRun.length > 0) {
    pushRow(rows, 'Harness-managed', sanitizedSelfRun.join(', '))
  }

  const deviceName = entry.device?.name ? sanitizeLine(entry.device.name, 80) : ''

  const pending = !entry.notice && entry.decision === null
  let status: WireReviewStatus = 'info'
  if (!entry.notice) {
    switch (entry.decision) {
      case null:
        status = 'pending'
        break
      case 'use':
      case 'all':
        status = 'applied'
        break
      case 'skip':
        status = 'declined'
        break
      case 'timeout':
        status = 'expired'
        break
    }
  }

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'use', style: 'primary' })
      if (!entry.folderTrust && !entry.instructions) {
        actions.push({ id: 'all', style: 'danger' })
      }
    }
    actions.push({ id: 'skip', style: 'secondary' })
  }

  const whole = entry.files !== undefined
  const mode: WireProjectMcpConfig['mode'] = entry.notice
    ? 'notice'
    : entry.folderTrust
      ? 'folder_trust'
      : entry.instructions
        ? 'instructions'
        : whole
          ? 'settings'
          : 'mcp'
  const warning = pending
    ? whole
      ? 'Project settings and declared MCP servers run locally with your user permissions. "Allow all" trusts future changes in this folder.'
      : 'Declared project MCP servers run locally with your user permissions.'
    : undefined

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    notice: entry.notice === true,
    instructions: entry.instructions === true,
    folderTrust: entry.folderTrust === true,
    decision: entry.decision,
    deviceName: deviceName || null,
    files: entry.files ?? null,
    servers,
    items,
    selfRun: entry.selfRun ?? null,
  })

  const projectMcp: WireProjectMcpConfig = {
    mode,
    decision: entry.decision,
    files: sanitizedFiles,
    items: structuredItems,
    ...(sanitizedSelfRun.length > 0 ? { selfRun: sanitizedSelfRun } : {}),
    ...(deviceName ? { deviceName } : {}),
  }

  const review: WireReview = {
    kind: 'project_mcp',
    status,
    digest,
    risk: pending ? 'high' : 'info',
    op: whole ? 'project_config' : 'project_mcp',
    summary: entry.notice
      ? 'Project config active in harness'
      : entry.decision
        ? `Decision: ${entry.decision}`
        : `${totalCount} declared item${totalCount === 1 ? '' : 's'}`,
    rows,
    projectMcp,
    ...(warning ? { warning } : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return {
    title: whole ? 'Project config approval' : 'Project MCP approval',
    body: buildBody(review),
    review,
  }
}

function projectMcpChange(entry: McpChangeEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  let incomplete = false
  let highRisk = false

  if (entry.action === 'add') {
    const server = entry.server
    if (!server || !sanitizeLine(server.title || server.name, MAX_LABEL_CHARS)) {
      incomplete = true
    } else {
      pushRow(rows, 'Server', server.title || server.name)
      pushRow(
        rows,
        server.type === 'http' ? 'Address' : 'Command',
        sanitizeCommandOrTarget(server.target),
        {
          mono: true,
        },
      )
      pushRow(
        rows,
        'Transport',
        server.type === 'http' ? (server.transport ?? 'streamable-http') : 'local command (stdio)',
      )
      if (server.type === 'stdio') highRisk = true
      if (server.values.length > MAX_SCOPE_ITEMS) {
        incomplete = true
      } else {
        for (const val of server.values) {
          const text =
            val.state === 'reference'
              ? val.reference
              : val.state === 'unset'
                ? '(unset — fill later)'
                : '(fixed value)'
          pushRow(rows, val.name, text, { mono: val.state === 'reference' })
        }
      }
      pushRow(rows, 'Agents', server.agents === 'all' ? 'All agents' : server.agents.join(', '))
    }
  } else {
    const items = Array.isArray(entry.items) ? entry.items : []
    if (items.length === 0 || items.length > MAX_SCOPE_ITEMS) {
      incomplete = true
    }
    for (const item of items.slice(0, MAX_SCOPE_ITEMS)) {
      pushRow(
        rows,
        `${sanitizeLine(item.title, 40)} › ${formatMcpSwitchTarget(item.target)}`,
        item.to ? 'On' : 'Off',
        { before: item.from ? 'On' : 'Off' },
      )
    }
  }

  let status: WireReviewStatus = 'pending'
  if (entry.outcome) {
    switch (entry.outcome.kind) {
      case 'done':
        status = entry.outcome.undone ? 'undone' : 'applied'
        break
      case 'declined':
        status = 'declined'
        break
      case 'expired':
        status = 'expired'
        break
      case 'ended':
        status = 'ended'
        break
      case 'failed':
        status = 'failed'
        break
    }
  }

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'confirm', style: 'primary' })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  } else if (
    entry.action === 'switch' &&
    entry.outcome?.kind === 'done' &&
    !entry.outcome.undone &&
    !entry.outcome.stale &&
    (entry.restore?.length ?? 0) > 0
  ) {
    actions.push({ id: 'undo', style: 'secondary' })
  }

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    action: entry.action,
    server: entry.server,
    items: entry.items,
    hasRestore: (entry.restore?.length ?? 0) > 0,
    outcome: entry.outcome,
  })

  const title =
    entry.action === 'add'
      ? `MCP · Add ${sanitizeLine(entry.server?.title ?? 'server', 80)}`
      : `MCP · Switch (${entry.items.length})`

  const review: WireReview = {
    kind: 'mcp_change',
    status,
    digest,
    risk: pending ? (highRisk ? 'high' : 'caution') : 'info',
    op: entry.action,
    summary:
      entry.outcome?.kind === 'failed'
        ? sanitizeLine(entry.outcome.message, MAX_SUMMARY_CHARS)
        : entry.outcome?.kind === 'done' && entry.outcome.check?.state === 'connected'
          ? `Connected (${entry.outcome.check.tools} tools)`
          : entry.outcome?.kind === 'done' && entry.outcome.check?.state === 'error'
            ? sanitizeLine(entry.outcome.check.reason, MAX_SUMMARY_CHARS)
            : title,
    rows,
    ...(pending && highRisk
      ? { warning: 'Local stdio MCP servers run with your user account permissions.' }
      : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return { title: sanitizeLine(title, MAX_TITLE_CHARS), body: buildBody(review), review }
}

function projectExtensionChange(entry: ExtensionChangeEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  let incomplete = false
  let highRisk = false

  if (entry.action === 'install') {
    const install = entry.install
    if (!install || !sanitizeLine(install.title || install.name, MAX_LABEL_CHARS)) {
      incomplete = true
    } else {
      const source =
        install.sourceKind === 'local'
          ? `local:${safePathBasename(install.sourceLabel)}`
          : sanitizeCommandOrTarget(install.sourceLabel)
      pushRow(rows, 'Extension', `${install.title || install.name} (${install.kind})`)
      pushRow(rows, 'Source', `${source} · ${install.trust}`, { mono: true })
      if (
        install.risk === 'high' ||
        install.hasScript ||
        install.hasHooks ||
        install.runtimeTier === 3
      ) {
        highRisk = true
      }
      if (install.runtimeTier !== undefined) {
        pushRow(rows, 'Runtime tier', `Tier ${install.runtimeTier}`)
      }
      const perms = install.permissions ?? []
      if (perms.length > MAX_SCOPE_ITEMS) {
        incomplete = true
      } else if (perms.length > 0) {
        pushRow(rows, 'Permissions', perms.map((p) => `${p.permission} (${p.risk})`).join(', '))
      }
      const servers = install.servers ?? []
      if (servers.length > 12) {
        incomplete = true
      } else {
        for (const s of servers) {
          pushRow(rows, `Server · ${s.name}`, sanitizeCommandOrTarget(s.runs), { mono: true })
        }
      }
    }
  } else {
    const items = Array.isArray(entry.items) ? entry.items : []
    if (items.length === 0 || items.length > MAX_SCOPE_ITEMS) {
      incomplete = true
    }
    for (const item of items.slice(0, MAX_SCOPE_ITEMS)) {
      pushRow(rows, `${sanitizeLine(item.title, 40)} › ${item.field}`, String(item.to), {
        before: String(item.from),
      })
    }
  }

  let status: WireReviewStatus = 'pending'
  if (entry.outcome) {
    switch (entry.outcome.kind) {
      case 'done':
        status = entry.outcome.undone ? 'undone' : 'applied'
        break
      case 'declined':
        status = 'declined'
        break
      case 'expired':
        status = 'expired'
        break
      case 'ended':
        status = 'ended'
        break
      case 'failed':
        status = 'failed'
        break
    }
  }

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'confirm', style: 'primary' })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  } else if (
    entry.outcome?.kind === 'done' &&
    !entry.outcome.undone &&
    !entry.outcome.stale &&
    (entry.restore?.length ?? 0) > 0
  ) {
    actions.push({ id: 'undo', style: 'secondary' })
  }

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    action: entry.action,
    install: entry.install,
    items: entry.items,
    hasRestore: (entry.restore?.length ?? 0) > 0,
    outcome: entry.outcome,
  })

  const title =
    entry.action === 'install'
      ? `Extension · Install ${sanitizeLine(entry.install?.title ?? 'extension', 80)}`
      : `Extension · Switch (${entry.items.length})`

  const review: WireReview = {
    kind: 'extension_change',
    status,
    digest,
    risk: pending ? (highRisk ? 'high' : 'caution') : 'info',
    op: entry.action,
    summary:
      entry.outcome?.kind === 'failed'
        ? sanitizeLine(entry.outcome.message, MAX_SUMMARY_CHARS)
        : title,
    rows,
    ...(pending && highRisk
      ? { warning: 'This extension declares scripts, hooks, or elevated runtime permissions.' }
      : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return { title: sanitizeLine(title, MAX_TITLE_CHARS), body: buildBody(review), review }
}

function projectArtifact(entry: ArtifactEntry): ProjectedReviewEntry {
  const title = sanitizeLine(entry.title, MAX_TITLE_CHARS) || 'Artifact'
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Action', entry.action)
  if (entry.version !== null) {
    pushRow(rows, 'Version', `v${entry.version}`)
  }
  if (entry.writes > 1) {
    pushRow(rows, 'Writes in turn', String(entry.writes))
  }

  const canOpen = entry.action !== 'delete' && Boolean(entry.artifactId && entry.artifactId.trim())
  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    artifactId: entry.artifactId,
    action: entry.action,
    version: entry.version,
    writes: entry.writes,
    title: entry.title,
  })

  const review: WireReview = {
    kind: 'artifact',
    status: 'info',
    digest,
    risk: 'info',
    op: entry.action,
    // Join only to summaries already visible in the library. Opening still requires a decision.
    artifact: {
      key: createHash('sha256')
        .update(entry.artifactId ?? '')
        .digest('hex'),
      version: entry.version,
      writes: entry.writes,
    },
    summary:
      entry.action === 'delete'
        ? 'Deleted artifact'
        : entry.version !== null
          ? `Version ${entry.version}`
          : entry.action,
    rows,
    actions: canOpen ? [{ id: 'open', style: 'secondary' }] : [],
  }

  return { title, body: buildBody(review), review }
}

function projectProjectHooks(entry: ProjectHooksEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  const events = Array.from(
    new Set(entry.hooks.map((h) => sanitizeLine(h.event, MAX_LABEL_CHARS)).filter(Boolean)),
  )
  pushRow(
    rows,
    'Declared hooks',
    `${entry.hooks.length} hook${entry.hooks.length === 1 ? '' : 's'}`,
  )
  if (events.length > 0) {
    pushRow(rows, 'Events', events.slice(0, MAX_SCOPE_ITEMS).join(', '), { mono: true })
  }
  const status: WireReviewStatus =
    entry.decision === null
      ? 'ended'
      : entry.decision === 'skip'
        ? 'declined'
        : entry.decision === 'timeout'
          ? 'expired'
          : 'applied'

  const review: WireReview = {
    kind: 'project_hooks',
    status,
    digest: computeDigest({ kind: entry.kind, id: entry.id, decision: entry.decision }),
    risk: 'info',
    summary: entry.decision
      ? `Legacy hooks decision: ${entry.decision}`
      : 'Legacy project hooks record (no longer active)',
    rows,
    actions: [],
    unsupported: 'legacy_closed',
  }
  return { title: 'Project hooks (legacy)', body: buildBody(review), review }
}

function projectControlAsk(entry: ControlAskEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Surface', entry.surface)
  pushRow(rows, 'Step', entry.step)
  if (entry.target) {
    pushRow(
      rows,
      'Target',
      /^https?:\/\//i.test(entry.target.trim())
        ? sanitizeUrl(entry.target)
        : sanitizeLine(entry.target, MAX_VALUE_CHARS),
    )
  }
  if (entry.reason) pushRow(rows, 'Reason', entry.reason)

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.outcome === 'done'
      ? 'applied'
      : entry.outcome === 'skipped'
        ? 'declined'
        : 'ended'

  const review: WireReview = {
    kind: 'control_ask',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      surface: entry.surface,
      step: entry.step,
      target: entry.target ?? null,
      reason: entry.reason,
      outcome: entry.outcome,
    }),
    risk: pending ? 'caution' : 'info',
    op: entry.step,
    summary: pending
      ? 'Complete this step on the target surface, then mark Done or Skip.'
      : `Outcome: ${entry.outcome ?? ''}`,
    rows,
    actions: pending
      ? [
          { id: 'confirm', style: 'primary' },
          { id: 'skip', style: 'secondary' },
        ]
      : [],
  }
  return {
    title: sanitizeLine(`Control handoff · ${entry.surface}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectSurfaceAccess(entry: SurfaceAccessEntry): ProjectedReviewEntry {
  const pending = entry.decision === null
  const rows: WireReviewRow[] = []
  let incomplete = false
  pushRow(rows, 'Surface', entry.surface)
  pushRow(rows, 'Target', entry.targetName || entry.surface)
  const flags: string[] = []
  if (entry.readOnly) flags.push('read-only')
  if (entry.passwords) flags.push('password typing enabled')
  if (entry.rename) flags.push(`rename to ${sanitizeLine(entry.rename, 40)}`)
  if (entry.browserTarget) flags.push('cross-profile browser switch')
  if (flags.length > 0) pushRow(rows, 'Scope', flags.join(' · '))
  if (entry.browserUpload) {
    pushRow(rows, 'Upload destination', sanitizeUrl(entry.browserUpload.url), { mono: true })
    if (entry.browserUpload.files.length > MAX_SCOPE_ITEMS) {
      incomplete = true
    }
    const fileNames = entry.browserUpload.files
      .slice(0, MAX_SCOPE_ITEMS)
      .map((f) => safePathBasename(f.name || f.path))
      .filter(Boolean)
    pushRow(
      rows,
      'Local files',
      `${entry.browserUpload.files.length} file${entry.browserUpload.files.length === 1 ? '' : 's'}${fileNames.length > 0 ? ` (${fileNames.join(', ')})` : ''}`,
    )
  }

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.decision === 'allow'
      ? entry.revoked
        ? 'undone'
        : 'applied'
      : entry.decision === 'deny'
        ? 'declined'
        : 'expired'

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({
        id: 'use',
        style: entry.passwords || entry.browserUpload ? 'danger' : 'primary',
      })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  }

  const review: WireReview = {
    kind: 'surface_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      surface: entry.surface,
      targetId: entry.targetId,
      targetName: entry.targetName,
      readOnly: entry.readOnly === true,
      passwords: entry.passwords === true,
      rename: entry.rename ?? null,
      browserTarget: entry.browserTarget === true,
      browserUpload: entry.browserUpload
        ? {
            url: entry.browserUpload.url,
            files: entry.browserUpload.files.map((f) => ({
              name: f.name,
              size: f.size,
            })),
          }
        : null,
      decision: entry.decision,
      revoked: entry.revoked === true,
    }),
    risk: pending ? 'high' : 'info',
    op: entry.surface,
    summary: pending
      ? entry.browserUpload
        ? 'Allow uploading these local files to the browser page?'
        : entry.rename
          ? `Allow renaming this ${entry.surface}?`
          : `Allow the agent to use this ${entry.surface}?`
      : `Access ${entry.revoked ? 'revoked' : (entry.decision ?? '')}`,
    rows,
    ...(pending && (entry.passwords || entry.browserUpload)
      ? { warning: 'High-risk request involving password entry or local file upload.' }
      : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }
  return {
    title: sanitizeLine(`Surface access · ${entry.surface}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectDeviceAccess(entry: DeviceAccessEntry): ProjectedReviewEntry {
  const pending = entry.decision === null
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Device', entry.deviceName || 'Mobile device')
  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.decision === 'deny'
      ? 'declined'
      : entry.decision === 'timeout'
        ? 'expired'
        : entry.revoked
          ? 'undone'
          : 'applied'

  const review: WireReview = {
    kind: 'device_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      deviceId: entry.deviceId,
      deviceName: entry.deviceName,
      decision: entry.decision,
      revoked: entry.revoked === true,
    }),
    risk: pending ? 'high' : 'info',
    summary: pending
      ? 'Allow the agent to inspect and control this mobile device?'
      : `Device access ${entry.revoked ? 'revoked' : (entry.decision ?? '')}`,
    rows,
    ...(pending
      ? { warning: 'Allowing device control lets the agent inspect and operate this device.' }
      : {}),
    actions: pending
      ? [
          { id: 'use', style: 'primary' },
          { id: 'all', style: 'secondary' },
          { id: 'decline', style: 'danger' },
        ]
      : [],
  }
  return {
    title: sanitizeLine(`Device access · ${entry.deviceName || 'Device'}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectComputerApp(
  entry: ComputerAppEntry,
  scope?: ComputerReviewScope,
): ProjectedReviewEntry {
  const pending = entry.decision === null
  const grantable =
    pending &&
    scope !== undefined &&
    scope.generation !== undefined &&
    !entry.device &&
    !entry.workSessionId &&
    Number.isSafeInteger(entry.requestId) &&
    typeof entry.appId === 'string' &&
    entry.appId.length > 0 &&
    typeof entry.appName === 'string' &&
    entry.appName.trim().length > 0
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Application', entry.appName || 'Desktop app')
  if (entry.workSessionTitle) pushRow(rows, 'From session', entry.workSessionTitle)

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.decision === 'deny'
      ? 'declined'
      : entry.decision === 'timeout'
        ? 'expired'
        : 'applied'

  const computerScope = scope
    ? { sessionId: scope.sessionId, generation: scope.generation }
    : undefined

  const review: WireReview = {
    kind: 'computer_app',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      appName: entry.appName,
      appId: entry.appId,
      requestId: entry.requestId,
      workSessionId: entry.workSessionId,
      ...(grantable ? { scope: computerScope } : {}),
      decision: entry.decision,
    }),
    risk: pending ? 'high' : 'info',
    summary: pending
      ? grantable
        ? 'Allow the agent to use this desktop app?'
        : 'Granting desktop app control is disabled here; you may explicitly deny it.'
      : `App access ${entry.decision ?? ''}`,
    rows,
    warning: pending
      ? 'Allowing desktop app control lets the agent inspect and operate windows in this app.'
      : undefined,
    actions: grantable
      ? [
          { id: 'use', style: 'primary' },
          { id: 'all', style: 'secondary' },
          { id: 'decline', style: 'danger' },
        ]
      : pending
        ? [{ id: 'decline', style: 'danger' }]
        : [],
    ...(pending && !grantable ? { unsupported: 'unsupported_kind' as const } : {}),
  }
  return {
    title: sanitizeLine(`Computer use · ${entry.appName || 'App'}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectComputerSetup(
  entry: ComputerSetupEntry,
  scope?: ComputerReviewScope,
): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const doneSet = new Set(entry.done)
  const remaining = entry.steps.filter((s) => !doneSet.has(s))
  const canEnable =
    pending &&
    scope?.canEnableComputerUse === true &&
    remaining.length === 1 &&
    remaining[0] === 'enable'

  const rows: WireReviewRow[] = []
  if (entry.steps.length > 0) pushRow(rows, 'Required setup', entry.steps.join(', '))
  if (entry.done.length > 0) pushRow(rows, 'Completed', entry.done.join(', '))
  if (pending && remaining.length > 0) pushRow(rows, 'Remaining', remaining.join(', '))
  if (entry.workSessionTitle) pushRow(rows, 'From session', entry.workSessionTitle)

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.outcome === 'ready'
      ? 'applied'
      : entry.outcome === 'declined'
        ? 'declined'
        : 'expired'

  const review: WireReview = {
    kind: 'computer_setup',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      steps: entry.steps,
      done: entry.done,
      outcome: entry.outcome,
      canEnable,
    }),
    risk: pending ? 'caution' : 'info',
    op: canEnable ? 'enable' : 'os_setup',
    summary: pending
      ? canEnable
        ? 'Turn on Computer use in Kettu to continue, or decline.'
        : 'Grant the required OS permissions in Settings, or decline this request.'
      : `Setup ${entry.outcome ?? ''}`,
    rows,
    actions: canEnable
      ? [
          { id: 'confirm', style: 'primary' },
          { id: 'decline', style: 'secondary' },
        ]
      : pending
        ? [{ id: 'decline', style: 'secondary' }]
        : [],
    ...(pending && !canEnable ? { unsupported: 'unsupported_kind' as const } : {}),
  }
  return { title: 'Computer use setup', body: buildBody(review), review }
}

function projectBrowserOrigin(entry: BrowserOriginEntry): ProjectedReviewEntry {
  const pending = entry.decision === null
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Site', sanitizeUrl(entry.origin), { mono: true })

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.decision === 'deny'
      ? 'declined'
      : entry.decision === 'timeout'
        ? 'expired'
        : 'applied'

  const review: WireReview = {
    kind: 'browser_origin',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      requestId: entry.requestId,
      origin: entry.origin,
      decision: entry.decision,
    }),
    risk: pending ? 'caution' : 'info',
    summary: pending
      ? 'Allow the agent to open this site in the session browser?'
      : `Origin ${entry.decision ?? ''}`,
    rows,
    actions: pending
      ? [
          { id: 'use', style: 'primary' },
          { id: 'all', style: 'secondary' },
          { id: 'decline', style: 'danger' },
        ]
      : [],
  }
  return { title: 'Browser site access', body: buildBody(review), review }
}

function safeOriginOnly(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = stripLoneSurrogates(raw).trim()
  if (!trimmed) return undefined
  try {
    const parsed = new URL(trimmed)
    if (
      (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') ||
      parsed.username ||
      parsed.password ||
      !parsed.hostname
    ) {
      return undefined
    }
    return parsed.origin
  } catch {
    return undefined
  }
}

function projectFileAccess(
  entry: FileAccessEntry,
  scope?: ComputerReviewScope,
): ProjectedReviewEntry {
  const pending =
    entry.source === 'tool' ? entry.outcome === null : entry.outcome === null && !entry.dismissed
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Access', entry.access)
  const names = entry.paths
    .slice(0, 6)
    .map((p) => safePathBasename(p))
    .filter(Boolean)
  pushRow(
    rows,
    entry.hasDirectory ? 'Protected folders' : 'Protected files',
    `${entry.paths.length} item${entry.paths.length === 1 ? '' : 's'}${names.length > 0 ? ` (${names.join(', ')})` : ''}`,
  )
  if (entry.reason) pushRow(rows, 'Reason', entry.reason)
  if (entry.copied && entry.copied.length > 0) {
    pushRow(rows, 'Read-only copies', String(entry.copied.length))
  }

  const isMacOs = (scope?.platform ?? process.platform) === 'darwin'
  const canPickSingleFile =
    pending && entry.access === 'read' && !entry.hasDirectory && entry.paths.length > 0
  const canOpenSettings = pending && isMacOs && scope?.canOpenFileAccessSettings === true
  const canReopen = pending && isMacOs

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.dismissed || entry.outcome === 'declined'
      ? 'declined'
      : entry.outcome === 'not_applicable'
        ? 'ended'
        : 'applied'

  const actions: WireReviewAction[] = []
  if (pending) {
    if (canPickSingleFile) {
      actions.push({ id: 'use', style: 'primary' })
    }
    actions.push({ id: 'confirm', style: canPickSingleFile ? 'secondary' : 'primary' })
    actions.push({ id: 'decline', style: 'secondary' })
  }

  const review: WireReview = {
    kind: 'file_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      source: entry.source,
      requestId: entry.requestId,
      access: entry.access,
      hasDirectory: entry.hasDirectory,
      paths: entry.paths,
      reason: entry.reason,
      outcome: entry.outcome,
      dismissed: entry.dismissed === true,
      isMacOs,
      canOpenSettings,
    }),
    risk: pending ? 'high' : 'info',
    op: entry.source,
    summary: pending
      ? canPickSingleFile
        ? 'Share a read-only copy of this file, verify Full Disk Access after granting it in macOS Settings, or decline.'
        : isMacOs
          ? 'Grant Full Disk Access in macOS System Settings, then check access or reopen Kettu.'
          : 'macOS Full Disk Access controls are only available on macOS; you can still check access or decline.'
      : `File access ${entry.dismissed ? 'dismissed' : (entry.outcome ?? '')}`,
    rows,
    ...(pending
      ? {
          fileAccess: {
            source: entry.source,
            access: entry.access,
            canPickFile: canPickSingleFile,
            canOpenSettings,
            canReopen,
            isMacOs,
          },
          warning: isMacOs
            ? 'Full Disk Access is a macOS System Settings permission. After turning it on, check access or reopen Kettu so macOS applies it.'
            : 'Full Disk Access is specific to macOS System Settings and cannot be granted directly on this OS.',
        }
      : {}),
    actions,
  }
  return { title: 'Protected file access', body: buildBody(review), review }
}

function projectProblemReport(
  entry: ProblemReportEntry,
  scope?: ComputerReviewScope,
): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Report', sanitizeLine(entry.title, MAX_VALUE_CHARS) || 'Problem report')
  if (entry.error)
    pushRow(rows, 'Error', sanitizeLine(entry.error, MAX_VALUE_CHARS), { mono: true })
  if (pending) {
    pushRow(rows, 'Includes', 'App info, recent logs, session & agent IDs')
  }
  if (entry.outcome?.kind === 'sent') {
    pushRow(rows, 'Report ID', entry.outcome.reportId, { mono: true })
  }
  const detailsRes = sanitizeMultiline(entry.details, MAX_PREVIEW_CHARS)
  const canSubmit = pending && scope?.canSubmitProblemReport !== false && !detailsRes.truncated

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.outcome?.kind === 'skipped'
      ? 'declined'
      : 'applied'

  const review: WireReview = {
    kind: 'problem_report',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      title: entry.title,
      details: entry.details,
      error: entry.error,
      outcome: entry.outcome,
    }),
    risk: pending ? 'caution' : 'info',
    summary: pending
      ? canSubmit
        ? 'Drafted diagnostic report ready to send or save locally.'
        : 'Diagnostic report packaging is unavailable here; you can skip.'
      : entry.outcome?.kind === 'sent'
        ? `Sent (${entry.outcome.reportId})`
        : entry.outcome?.kind === 'saved'
          ? 'Saved locally'
          : 'Not sent',
    rows,
    ...(detailsRes.text ? { preview: detailsRes.text } : {}),
    actions: canSubmit
      ? [
          { id: 'confirm', style: 'primary' },
          { id: 'skip', style: 'secondary' },
        ]
      : pending
        ? [{ id: 'skip', style: 'secondary' }]
        : [],
    ...(pending && !canSubmit
      ? {
          unsupported: detailsRes.truncated
            ? ('incomplete_scope' as const)
            : ('unsupported_kind' as const),
        }
      : {}),
  }
  return { title: 'Problem report', body: buildBody(review), review }
}

function projectBotTargetAccess(entry: BotTargetAccessEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  let incomplete = false

  let status: WireReviewStatus = 'pending'
  if (entry.outcome) {
    switch (entry.outcome.decision) {
      case 'allow_once':
      case 'allow_permanent':
        status = 'applied'
        break
      case 'decline':
        status = 'declined'
        break
      case 'expired':
        status = 'expired'
        break
      case 'ended':
        status = 'ended'
        break
    }
  }

  if (entry.handoff) {
    const handoff = entry.handoff
    pushRow(rows, 'Bot', `${entry.botName} (@${entry.botHandle})`)
    pushRow(rows, 'Hand off to', `${handoff.name} (@${handoff.handle})`)
    pushRow(rows, 'Scope', 'Just this once')
    const jobRes = sanitizeMultiline(handoff.text, MAX_PREVIEW_CHARS)
    if (pending && jobRes.truncated) incomplete = true

    const actions: WireReviewAction[] = []
    let unsupported: WireReviewUnsupported | undefined
    if (pending) {
      if (incomplete) {
        unsupported = 'incomplete_scope'
      } else {
        actions.push({ id: 'use', style: 'primary' })
      }
      actions.push({ id: 'decline', style: 'secondary' })
    }

    const review: WireReview = {
      kind: 'bot_target_access',
      status,
      digest: computeDigest({
        kind: entry.kind,
        id: entry.id,
        botId: entry.botId,
        handoff,
        outcome: entry.outcome,
      }),
      risk: pending ? 'caution' : 'info',
      op: 'handoff',
      summary: pending
        ? `Allow ${sanitizeLine(entry.botName, 40)} to hand this job off to @${sanitizeLine(handoff.handle, 40)}?`
        : `Handoff ${entry.outcome?.decision ?? ''}`,
      rows,
      botTarget: {
        handoff: true,
        requestedLevel: 'read',
      },
      ...(jobRes.text ? { preview: jobRes.text } : {}),
      actions,
      ...(unsupported ? { unsupported } : {}),
    }
    return {
      title: sanitizeLine(`Bot handoff · @${handoff.handle}`, MAX_TITLE_CHARS),
      body: buildBody(review),
      review,
    }
  }

  const requestedLevel: BotGrantLevel = entry.level ?? 'read'
  const registerOnly = entry.registerProjectOnly === true
  const unregisterOnly = entry.unregisterProjectOnly === true
  const hasRequestedProject = Boolean(entry.requestedProjectPath)
  const existingKeys = new Set(
    (entry.existingProjects ?? []).map((p) => normalizeBotProjectPath(p, entry.platform)),
  )

  pushRow(rows, 'Bot', `${entry.botName} (@${entry.botHandle})`)
  pushRow(rows, 'Host', entry.online ? entry.hostName : `${entry.hostName} (offline)`)
  if (entry.requestedProjectName || entry.requestedProjectPath) {
    pushRow(
      rows,
      entry.requestedFolder ? 'Folder' : 'Project',
      entry.requestedProjectName || safePathBasename(entry.requestedProjectPath),
    )
  }
  if (entry.existingFolderGrantLevel) {
    pushRow(rows, 'Existing folder grant', entry.existingFolderGrantLevel)
  }
  if (registerOnly) {
    pushRow(rows, 'Action', 'Register folder as sidebar project')
  } else if (unregisterOnly) {
    pushRow(rows, 'Action', 'Unregister selected sidebar projects')
  } else {
    pushRow(rows, 'Requested level', requestedLevel)
  }
  if (entry.reason) pushRow(rows, 'Reason', entry.reason)

  const rawProjects = Array.isArray(entry.availableProjects) ? entry.availableProjects : []
  if (pending && !hasRequestedProject && rawProjects.length > MAX_BOT_PROJECTS) {
    incomplete = true
  }
  const projects: WireBotTargetProject[] = rawProjects
    .slice(0, MAX_BOT_PROJECTS)
    .map((proj, index) => {
      const key = normalizeBotProjectPath(proj.path, entry.platform)
      const existing = existingKeys.has(key)
      return {
        index,
        name:
          sanitizeLine(proj.name || safePathBasename(proj.path), MAX_LABEL_CHARS) ||
          `Project ${index + 1}`,
        ...(existing ? { existing: true } : {}),
        ...(unregisterOnly ? { selected: true } : {}),
      }
    })

  if (
    pending &&
    (registerOnly || unregisterOnly) &&
    !hasRequestedProject &&
    projects.length === 0
  ) {
    incomplete = true
  }

  const canLowerToRead = !registerOnly && !unregisterOnly && requestedLevel !== 'read'
  const canAllProjects = !registerOnly && !unregisterOnly && !hasRequestedProject
  const canPromoteProject =
    !registerOnly &&
    !unregisterOnly &&
    entry.requestedFolder === true &&
    entry.hostId === null &&
    hasRequestedProject
  const existingFolderLevel = entry.existingFolderGrantLevel
  const isFolderMigration =
    !registerOnly &&
    !unregisterOnly &&
    !entry.requestedFolder &&
    hasRequestedProject &&
    existingFolderLevel !== undefined
  const migration = isFolderMigration
    ? botTargetAccessMigrationLevel(requestedLevel, existingFolderLevel)
    : null

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else if (registerOnly || unregisterOnly) {
      actions.push({ id: 'all', style: unregisterOnly ? 'danger' : 'primary' })
    } else if (isFolderMigration) {
      actions.push({ id: 'all', style: 'primary' })
      actions.push({ id: 'use', style: 'secondary' })
    } else {
      actions.push({ id: 'use', style: 'primary' })
      actions.push({ id: 'all', style: 'secondary' })
      if (canPromoteProject) {
        actions.push({ id: 'confirm', style: 'secondary' })
      }
    }
    actions.push({ id: 'decline', style: 'danger' })
  }

  const review: WireReview = {
    kind: 'bot_target_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      hostId: entry.hostId,
      platform: entry.platform,
      requestedProjectPath: entry.requestedProjectPath,
      requestedFolder: entry.requestedFolder === true,
      registerProjectOnly: registerOnly,
      unregisterProjectOnly: unregisterOnly,
      existingFolderGrantLevel: existingFolderLevel ?? null,
      availableProjects: rawProjects.map((p) => p.path),
      existingProjects: entry.existingProjects,
      level: requestedLevel,
      reason: entry.reason,
      outcome: entry.outcome,
    }),
    risk: pending ? 'high' : 'info',
    op: registerOnly
      ? 'register_project'
      : unregisterOnly
        ? 'unregister_project'
        : isFolderMigration
          ? 'migrate_project'
          : 'target_access',
    summary: pending
      ? registerOnly
        ? 'Allow registering this folder as a sidebar project and granting access?'
        : unregisterOnly
          ? 'Allow unregistering the selected projects from the sidebar?'
          : isFolderMigration
            ? 'Migrate existing folder grant to a project grant, or allow just this once?'
            : hasRequestedProject
              ? `Allow ${sanitizeLine(entry.botName, 40)} to access this target?`
              : 'Choose all projects or select specific projects to authorize.'
      : `Outcome: ${entry.outcome?.decision ?? ''}`,
    rows,
    ...(pending
      ? {
          botTarget: {
            ...(registerOnly ? { registerOnly: true } : {}),
            ...(unregisterOnly ? { unregisterOnly: true } : {}),
            requestedLevel,
            ...(canLowerToRead ? { canLowerToRead: true } : {}),
            ...(canAllProjects ? { canAllProjects: true } : {}),
            ...(hasRequestedProject ? { hasRequestedProject: true } : {}),
            ...(canPromoteProject ? { canPromoteProject: true } : {}),
            ...(isFolderMigration && migration && existingFolderLevel
              ? {
                  isFolderMigration: true,
                  migrationRaisesLevel: migration.raisesLevel,
                  migrationTargetLevel: botAccessOfLevel(migration.targetLevel),
                  existingFolderLevel: botAccessOfLevel(existingFolderLevel),
                }
              : {}),
            ...(!hasRequestedProject && projects.length > 0 ? { projects } : {}),
          },
        }
      : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }
  return {
    title: sanitizeLine(`Bot access · ${entry.botName}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotSshAccess(entry: BotSshAccessEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Bot', entry.botName)
  pushRow(rows, 'Server', entry.production ? `${entry.alias} (production)` : entry.alias)
  if (entry.endpoint) pushRow(rows, 'Endpoint', entry.endpoint, { mono: true })
  pushRow(rows, 'Requested level', entry.level, { before: entry.current })
  if (entry.reason) pushRow(rows, 'Reason', entry.reason)

  let status: WireReviewStatus = 'pending'
  if (entry.outcome) {
    switch (entry.outcome.decision) {
      case 'allow_once':
      case 'allow_permanent':
        status = 'applied'
        break
      case 'decline':
        status = 'declined'
        break
      case 'expired':
        status = 'expired'
        break
      case 'ended':
        status = 'ended'
        break
    }
  }

  const review: WireReview = {
    kind: 'bot_ssh_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      serverId: entry.serverId,
      alias: entry.alias,
      endpoint: entry.endpoint,
      production: entry.production,
      current: entry.current,
      level: entry.level,
      reason: entry.reason,
      outcome: entry.outcome,
    }),
    risk: pending ? 'high' : 'info',
    op: entry.level,
    summary: pending
      ? `Allow ${sanitizeLine(entry.botName, 40)} to access ${sanitizeLine(entry.alias, 40)}?`
      : `Outcome: ${entry.outcome?.decision ?? ''}`,
    rows,
    ...(pending && entry.production ? { warning: 'This SSH server is marked as production.' } : {}),
    actions: pending
      ? [
          { id: 'use', style: entry.production ? 'danger' : 'primary' },
          { id: 'all', style: 'secondary' },
          { id: 'decline', style: 'secondary' },
        ]
      : [],
  }
  return {
    title: sanitizeLine(`Bot SSH access · ${entry.alias}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectReadOnlyApproval(
  kind: WireReviewKind,
  title: string,
  status: WireReviewStatus,
  rows: WireReviewRow[],
  summary: string,
  digestPayload: unknown,
  risk: WireReviewRisk = status === 'pending' ? 'high' : 'info',
): ProjectedReviewEntry {
  const review: WireReview = {
    kind,
    status,
    digest: computeDigest(digestPayload),
    risk,
    summary: sanitizeLine(summary, MAX_SUMMARY_CHARS),
    rows,
    actions: [],
    ...(status === 'pending' ? { unsupported: 'unsupported_kind' as const } : {}),
  }
  return { title: sanitizeLine(title, MAX_TITLE_CHARS), body: buildBody(review), review }
}

function projectSshAccess(entry: SshAccessEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const targets = Array.isArray(entry.targets) ? entry.targets : []
  const incomplete = pending && (targets.length === 0 || targets.length > MAX_SCOPE_ITEMS)
  const hasProd = targets.some((t) => t.tier === 'production')
  const rows: WireReviewRow[] = []
  for (const t of targets.slice(0, MAX_SCOPE_ITEMS)) {
    const label = `${sanitizeLine(t.alias, 40)}${t.tier === 'production' ? ' [PROD]' : ` (${t.tier})`}`
    const value = t.jumpAlias ? `${t.endpoint} via ${sanitizeLine(t.jumpAlias, 40)}` : t.endpoint
    pushRow(rows, label, value, {
      mono: true,
      warning: t.tier === 'production' ? 'Production host' : undefined,
    })
  }
  if (entry.groupLabel) pushRow(rows, 'Group', entry.groupLabel)
  pushRow(rows, 'Requested level', entry.requestedLevel)
  pushRow(
    rows,
    'Default lease',
    entry.defaultDurationMinutes === 0 ? 'Session' : `${entry.defaultDurationMinutes} min`,
  )
  if (entry.reason) pushRow(rows, 'Reason', entry.reason)
  if (entry.outcome?.kind === 'granted') {
    pushRow(
      rows,
      'Granted',
      `${entry.outcome.level} · ${entry.outcome.durationMinutes === 0 ? 'session' : `${entry.outcome.durationMinutes} min`}${entry.outcome.revoked ? ' (revoked)' : ''}`,
    )
  }

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.outcome!.kind === 'granted'
      ? entry.outcome!.revoked
        ? 'undone'
        : 'applied'
      : entry.outcome!.kind === 'denied'
        ? 'declined'
        : entry.outcome!.kind

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'confirm', style: hasProd ? 'danger' : 'primary' })
      if (entry.requestedLevel === 'exec') {
        actions.push({ id: 'use', style: 'secondary' })
      }
    }
    actions.push({ id: 'decline', style: 'secondary' })
  }

  const review: WireReview = {
    kind: 'ssh_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      requestedLevel: entry.requestedLevel,
      defaultDurationMinutes: entry.defaultDurationMinutes,
      reason: entry.reason,
      targets: targets.map((t) => ({
        id: t.id,
        alias: t.alias,
        endpoint: t.endpoint,
        tier: t.tier,
        jumpAlias: t.jumpAlias ?? null,
      })),
      outcome: entry.outcome,
    }),
    risk: pending ? (hasProd || entry.requestedLevel === 'exec' ? 'high' : 'caution') : 'info',
    op: entry.requestedLevel,
    summary: pending
      ? `Grant ${entry.requestedLevel} SSH access to ${targets.length} host${targets.length === 1 ? '' : 's'}?`
      : `SSH lease ${status}`,
    rows,
    ...(pending && !incomplete
      ? {
          sshAccess: {
            requestedLevel: entry.requestedLevel,
            defaultDuration: entry.defaultDurationMinutes,
            allowReadOnly: entry.requestedLevel === 'exec',
          },
        }
      : {}),
    ...(pending && hasProd
      ? { warning: 'Includes production SSH hosts. Choose lease duration carefully.' }
      : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }
  return { title: 'Managed SSH access', body: buildBody(review), review }
}

function projectSshExec(entry: SshExecEntry): ProjectedReviewEntry {
  const pendingExec = entry.outcome === null && entry.phase === 'pending_exec'
  const pendingRollout = entry.outcome === null && entry.phase === 'pending_rollout'
  const pending = entry.outcome === null
  const targets = Array.isArray(entry.targets) ? entry.targets : []
  const commandRes = sanitizeMultiline(entry.command, MAX_SSH_COMMAND_CHARS)
  const incomplete =
    pendingExec &&
    (!commandRes.text ||
      commandRes.truncated ||
      targets.length === 0 ||
      targets.length > MAX_SCOPE_ITEMS)

  const rows: WireReviewRow[] = []
  for (const t of targets.slice(0, MAX_SCOPE_ITEMS)) {
    const label = `${sanitizeLine(t.alias, 40)}${t.tier === 'production' ? ' [PROD]' : ` (${t.tier})`}`
    pushRow(rows, label, t.endpoint, { mono: true })
  }
  if (entry.cwd)
    pushRow(rows, 'Working dir', sanitizeLine(entry.cwd, MAX_VALUE_CHARS), { mono: true })
  pushRow(rows, 'Phase', entry.phase)
  if (entry.canaryTargetAlias && targets.length >= 2) {
    pushRow(rows, 'Canary host', sanitizeLine(entry.canaryTargetAlias, 60))
  }
  if (entry.hasProduction) pushRow(rows, 'Environment', 'Includes production hosts')
  if (entry.highRiskMatches.length > 0) {
    const labels = entry.highRiskMatches
      .slice(0, 6)
      .map((m) => sanitizeLine(m.label || m.id, 80))
      .filter(Boolean)
    pushRow(
      rows,
      'Risk warnings',
      labels.length > 0
        ? labels.join('; ')
        : `${entry.highRiskMatches.length} high-risk pattern${entry.highRiskMatches.length === 1 ? '' : 's'} detected`,
    )
  }
  if (entry.canaryResult) {
    const cr = entry.canaryResult
    const exit = cr.exitCode !== null ? `exit ${cr.exitCode}` : cr.status
    pushRow(
      rows,
      `Canary · ${sanitizeLine(cr.alias, 40)}`,
      `${cr.status} (${exit}, ${cr.durationMs}ms)`,
    )
    if (cr.error) pushRow(rows, 'Canary error', cr.error)
  }
  if (entry.progress && (entry.phase === 'canary_running' || entry.phase === 'rolling')) {
    pushRow(
      rows,
      'Progress',
      `${entry.progress.completed}/${entry.progress.total}${entry.progress.currentAlias ? ` (${sanitizeLine(entry.progress.currentAlias, 40)})` : ''}`,
    )
  }
  if (entry.outcome && 'nodes' in entry.outcome) {
    const okCount = entry.outcome.nodes.filter((n) => n.status === 'ok').length
    pushRow(
      rows,
      'Nodes',
      `${okCount}/${entry.outcome.nodes.length} ok (${entry.outcome.durationMs}ms)`,
    )
  }

  const canaryFailed =
    entry.canaryResult !== undefined &&
    (entry.canaryResult.status !== 'ok' ||
      (entry.canaryResult.exitCode !== null && entry.canaryResult.exitCode !== 0))

  let previewText = commandRes.text
  if (pendingRollout && entry.canaryResult) {
    const chunks = [commandRes.text ? `$ ${commandRes.text}` : '']
    if (entry.canaryResult.stdout) {
      chunks.push(`--- stdout ---\n${sanitizeMultiline(entry.canaryResult.stdout, 1_200).text}`)
    }
    if (entry.canaryResult.stderr) {
      chunks.push(`--- stderr ---\n${sanitizeMultiline(entry.canaryResult.stderr, 1_200).text}`)
    }
    previewText = chunks.filter(Boolean).join('\n\n')
  }

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.outcome!.kind === 'done'
      ? 'applied'
      : entry.outcome!.kind === 'denied'
        ? 'declined'
        : entry.outcome!.kind === 'expired' || entry.outcome!.kind === 'ended'
          ? entry.outcome!.kind
          : 'failed'

  const danger = entry.hasProduction || entry.highRiskMatches.length > 0
  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pendingExec) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'confirm', style: danger ? 'danger' : 'primary' })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  } else if (pendingRollout) {
    if (canaryFailed) {
      actions.push({ id: 'stop', style: 'primary' })
      actions.push({ id: 'confirm', style: 'danger' })
    } else {
      actions.push({ id: 'confirm', style: entry.hasProduction ? 'danger' : 'primary' })
      actions.push({ id: 'stop', style: 'secondary' })
    }
  }

  const targetAliases = targets
    .slice(0, MAX_SCOPE_ITEMS)
    .map((t) => sanitizeLine(t.alias, 80))
    .filter(Boolean)
  const canCanary = targets.length >= 2 && targetAliases.length >= 2
  const defaultCanaryAlias = sanitizeLine(entry.canaryTargetAlias || targets[0]?.alias || '', 80)

  const review: WireReview = {
    kind: 'ssh_exec',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      phase: entry.phase,
      command: entry.command,
      cwd: entry.cwd ?? null,
      hasProduction: entry.hasProduction,
      highRiskMatches: entry.highRiskMatches,
      defaultCanary: entry.defaultCanary,
      canaryTargetAlias: entry.canaryTargetAlias,
      targets: targets.map((t) => ({
        id: t.id,
        alias: t.alias,
        endpoint: t.endpoint,
        tier: t.tier,
      })),
      canaryResult: entry.canaryResult ?? null,
      outcome: entry.outcome,
    }),
    risk: pending ? (danger || canaryFailed ? 'high' : 'caution') : 'info',
    op: entry.phase,
    summary: pendingExec
      ? `Run command on ${targets.length} SSH host${targets.length === 1 ? '' : 's'}?`
      : pendingRollout
        ? canaryFailed
          ? 'Canary failed. Stop rollout recommended, or continue explicitly.'
          : `Canary succeeded. Continue rollout to remaining ${Math.max(0, targets.length - 1)} host${targets.length - 1 === 1 ? '' : 's'}?`
        : pending
          ? `SSH command ${entry.phase}`
          : `SSH command ${status}`,
    rows,
    ...(pendingExec || pendingRollout
      ? {
          sshExec: {
            phase: entry.phase,
            canCanary,
            defaultCanary: canCanary && entry.defaultCanary,
            canaryAlias: defaultCanaryAlias,
            targetAliases,
            ...(canaryFailed ? { canaryFailed: true } : {}),
          },
        }
      : {}),
    ...(previewText ? { preview: previewText } : {}),
    ...(pending && danger
      ? {
          warning:
            entry.highRiskMatches.length > 0
              ? 'High-risk command patterns detected. Verify the full command and targets before running.'
              : 'Command targets production SSH hosts.',
        }
      : pendingRollout && canaryFailed
        ? { warning: 'Canary host returned a non-zero status or error.' }
        : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }
  return { title: 'Managed SSH command', body: buildBody(review), review }
}

function projectSshAlert(entry: SshAlertEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Server', entry.alias)
  pushRow(rows, 'Alert', entry.alertKind)
  return projectReadOnlyApproval(
    'ssh_alert',
    `SSH security alert · ${entry.alias}`,
    'failed',
    rows,
    'Blocked by SSH host key verification.',
    { kind: entry.kind, id: entry.id, alertKind: entry.alertKind },
    'high',
  )
}

function formatByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function projectMarketPublish(entry: MarketPublishEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  let incomplete = false

  pushRow(rows, 'Item', `${entry.item.name} (${entry.item.kind})`)
  if (entry.item.slug) pushRow(rows, 'Slug', entry.item.slug, { mono: true })
  if (entry.item.harness) pushRow(rows, 'Harness', entry.item.harness)
  pushRow(rows, 'Action', entry.action)
  pushRow(rows, 'Visibility', entry.visibility)
  if (entry.version) {
    pushRow(rows, 'Version', entry.version, { before: entry.previous ?? undefined })
  }
  if (entry.installs > 0) pushRow(rows, 'Installs', String(entry.installs))
  if (entry.folder) pushRow(rows, 'Folder', safeRelativeFile(entry.folder), { mono: true })
  if (entry.manifest) pushRow(rows, 'Manifest', safeRelativeFile(entry.manifest), { mono: true })
  if (entry.files.length > 0) {
    pushRow(rows, 'Package', `${entry.files.length} files (${formatByteSize(entry.bytes)})`)
  }
  if (entry.adds.length > 0) pushRow(rows, 'Includes', entry.adds.join(', '))
  if (entry.runs.length > MAX_SCOPE_ITEMS) {
    incomplete = true
  } else if (entry.runs.length > 0) {
    pushRow(
      rows,
      'Runs',
      entry.runs
        .map((r) => sanitizeCommandOrTarget(r))
        .filter(Boolean)
        .join(' · '),
      { mono: true },
    )
  }
  if (entry.plugin?.permissions?.length) {
    pushRow(rows, 'Plugin permissions', entry.plugin.permissions.join(', '))
  }
  if (entry.publisher?.suggested) {
    pushRow(rows, 'Publisher handle', entry.publisher.suggested, { mono: true })
  }
  if (entry.outcome?.kind === 'failed' && entry.outcome.message) {
    pushRow(rows, 'Error', entry.outcome.message)
  }

  const previewParts: string[] = []
  if (entry.item.description) {
    previewParts.push(sanitizeMultiline(entry.item.description, 800).text)
  }
  if (entry.notes) {
    previewParts.push(`Release notes:\n${sanitizeMultiline(entry.notes, 800).text}`)
  }
  if (entry.changes && entry.changes.length > 0) {
    const summaryLines = entry.changes.slice(0, 12).map((c) => {
      const prefix = c.status === 'added' ? '+' : c.status === 'removed' ? '-' : '~'
      return `${prefix} ${safeRelativeFile(c.path)}`
    })
    if (entry.changes.length > 12) {
      summaryLines.push(`… +${entry.changes.length - 12} more files`)
    }
    previewParts.push(summaryLines.join('\n'))
  }
  const previewText = previewParts.filter(Boolean).join('\n\n')

  const status: WireReviewStatus = !entry.outcome
    ? 'pending'
    : entry.outcome.kind === 'published' ||
        entry.outcome.kind === 'unlisted' ||
        entry.outcome.kind === 'deleted'
      ? 'applied'
      : entry.outcome.kind === 'failed'
        ? 'failed'
        : entry.outcome.kind === 'expired'
          ? 'expired'
          : entry.outcome.kind === 'ended' || entry.outcome.kind === 'interrupted'
            ? 'ended'
            : entry.outcome.kind === 'later'
              ? 'declined'
              : 'info'

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'confirm', style: entry.action === 'delete' ? 'danger' : 'primary' })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  }

  const defaultVisibility: 'public' | 'link' | 'private' =
    entry.visibility === 'link' || entry.visibility === 'private' ? entry.visibility : 'public'

  const review: WireReview = {
    kind: 'market_publish',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      action: entry.action,
      item: entry.item,
      listingId: entry.listingId,
      version: entry.version,
      previous: entry.previous,
      visibility: entry.visibility,
      notes: entry.notes,
      runs: entry.runs,
      fileCount: entry.files.length,
      bytes: entry.bytes,
      publisher: entry.publisher,
      outcome: entry.outcome,
    }),
    risk: pending
      ? entry.action === 'delete' || entry.runs.length > 0
        ? 'high'
        : 'caution'
      : 'info',
    op: entry.action,
    summary: pending
      ? `${entry.action} ${sanitizeLine(entry.item.name, 60)} (${entry.visibility})`
      : entry.outcome?.kind === 'failed'
        ? sanitizeLine(entry.outcome.message, MAX_SUMMARY_CHARS)
        : `Publish ${entry.outcome?.kind ?? status}`,
    rows,
    ...(pending && !incomplete
      ? {
          marketPublish: {
            action: entry.action,
            ...(entry.action === 'publish' && entry.listingId === null
              ? { canChooseVisibility: true }
              : {}),
            defaultVisibility,
            ...(entry.notes
              ? { initialNotes: sanitizeMultiline(entry.notes, LISTING_NOTES_CHARS).text }
              : {}),
            ...(entry.publisher?.suggested
              ? { suggestedHandle: sanitizeLine(entry.publisher.suggested, 32) }
              : {}),
            maxNotesChars: LISTING_NOTES_CHARS,
          },
        }
      : {}),
    ...(previewText ? { preview: previewText } : {}),
    ...(pending && entry.action === 'delete'
      ? { warning: 'Deleting permanently removes this private Marketplace listing.' }
      : pending && entry.visibility === 'public' && entry.action === 'publish'
        ? { warning: 'Public listings are visible to anyone on Kettu Marketplace.' }
        : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return {
    title: sanitizeLine(`Marketplace · ${entry.action} ${entry.item.name}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotChannelReply(entry: BotChannelReplyEntry): ProjectedReviewEntry {
  const pending = entry.state === 'waiting'
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Channel', entry.channelTitle)
  if (entry.chatTitle) pushRow(rows, 'Chat', entry.chatTitle)
  if (entry.sendAs) pushRow(rows, 'Send as', entry.sendAs)
  if (entry.ask) {
    const askText = entry.ask.senderLabel
      ? `${sanitizeLine(entry.ask.senderLabel, 40)}: ${sanitizeLine(entry.ask.text, 160)}`
      : sanitizeLine(entry.ask.text, 200)
    pushRow(rows, 'Replying to', askText)
  }
  if (entry.files && entry.files.length > 0) {
    const names = entry.files
      .slice(0, 8)
      .map((f) => safePathBasename(f.name))
      .filter(Boolean)
    pushRow(
      rows,
      'Attachments',
      `${entry.files.length} file${entry.files.length === 1 ? '' : 's'}${names.length > 0 ? ` (${names.join(', ')})` : ''}`,
    )
  }
  if (entry.error) pushRow(rows, 'Error', entry.error)

  const bodyRes = sanitizeMultiline(entry.body, MAX_CHANNEL_PREVIEW_CHARS)
  const incomplete = pending && bodyRes.truncated

  const status: WireReviewStatus =
    entry.state === 'waiting'
      ? 'pending'
      : entry.state === 'sent'
        ? 'applied'
        : entry.state === 'kept'
          ? 'declined'
          : 'failed'

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (pending) {
    if (incomplete) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'confirm', style: 'primary' })
    }
    actions.push({ id: 'keep', style: 'secondary' })
  }

  const review: WireReview = {
    kind: 'bot_channel_reply',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      replyId: entry.replyId,
      channelKey: entry.channelKey,
      chatTitle: entry.chatTitle,
      sendAs: entry.sendAs,
      body: entry.body,
      files: entry.files?.map((f) => ({ name: f.name, size: f.size })) ?? null,
      state: entry.state,
    }),
    risk: pending ? 'caution' : 'info',
    op: entry.channelKey,
    summary: pending
      ? `Review reply before sending to ${sanitizeLine(entry.chatTitle || entry.channelTitle, 60)}.`
      : entry.state === 'sent'
        ? entry.edited
          ? 'Sent (edited)'
          : 'Sent to channel'
        : `Reply ${entry.state}`,
    rows,
    ...(pending && !incomplete
      ? {
          botChannelReply: {
            editable: true,
            initialText: bodyRes.text,
            maxChars: BOT_CHANNEL_REPLY_CHARS,
          },
        }
      : {}),
    ...(bodyRes.text ? { preview: bodyRes.text } : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return {
    title: sanitizeLine(`Bot reply · ${entry.channelTitle}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function deliveryBaseShortName(base: string | null): string | undefined {
  if (!base) return undefined
  const cleaned = sanitizeLine(base.replace(/^refs\/(?:heads|remotes\/[^/]+)\//, ''), 60)
  return cleaned || undefined
}

function projectBotDelivery(entry: BotDeliveryEntry): ProjectedReviewEntry {
  const delivery = entry.delivery
  const empty = delivery.empty === true
  const waits = botDeliveryWaits(delivery)
  const stuck = botDeliveryStuck(delivery)
  const discarded = delivery.choice === 'discard'
  const merged = botDeliveryMerged(delivery)
  const settled = discarded || delivery.cleanedAt !== undefined
  const passed = delivery.passedAt !== undefined && !settled && !merged
  const mergeStep = delivery.steps.find((step) => step.kind === 'merge')
  const canHold = !settled && !passed && mergeStep !== undefined && mergeStep.state !== 'done'
  const showNoRule = !empty && waits && !stuck && delivery.rule === null && !delivery.choice
  const baseShort = deliveryBaseShortName(delivery.base)

  const rows: WireReviewRow[] = []
  pushRow(rows, 'Project', entry.projectName)
  if (entry.branch) pushRow(rows, 'Branch', entry.branch, { mono: true })
  const diffParts: string[] = []
  if ((delivery.files ?? 0) > 0) {
    diffParts.push(`+${delivery.added ?? 0} -${delivery.removed ?? 0}`)
    diffParts.push(`${delivery.files} file${delivery.files === 1 ? '' : 's'}`)
  }
  const diffSummary = diffParts.length > 0 ? diffParts.join(' · ') : undefined
  if (diffSummary) pushRow(rows, 'Diff', diffSummary, { mono: true })
  if (empty) {
    pushRow(rows, 'Delivery', 'No code changes to deliver')
  } else if (passed) {
    pushRow(rows, 'Delivery', 'Handled in chat')
  } else if (discarded) {
    pushRow(
      rows,
      'Delivery',
      delivery.cleanedAt !== undefined ? 'Discarded and cleaned up' : 'Discarded (worktree kept)',
    )
  } else if (merged) {
    pushRow(rows, 'Delivery', delivery.cleanedAt !== undefined ? 'Merged and cleaned up' : 'Merged')
  } else if (delivery.held) {
    pushRow(rows, 'Delivery', 'Held before merge')
  }

  const checks: WireBotDeliveryCheck[] = delivery.checks.slice(0, 8).map((c) => ({
    name: sanitizeLine(c.name, 60) || 'check',
    ok: c.ok,
    ...(c.count !== undefined ? { count: c.count } : {}),
  }))
  const steps: WireBotDeliveryStep[] = delivery.steps.slice(0, 8).map((s) => ({
    kind: s.kind,
    state: s.state,
    ...(s.pr !== undefined ? { pr: s.pr } : {}),
    ...(s.passed !== undefined ? { passed: s.passed } : {}),
    ...(s.total !== undefined ? { total: s.total } : {}),
    ...(s.into ? { into: deliveryBaseShortName(s.into) } : {}),
  }))

  const actions: WireReviewAction[] = []
  if (!empty && !settled && !passed) {
    if (waits) {
      actions.push({ id: 'confirm', style: 'primary' })
      actions.push({ id: 'use', style: 'secondary' })
      actions.push({ id: 'decline', style: 'danger' })
    } else if (canHold) {
      if (delivery.held) {
        actions.push({ id: 'confirm', style: 'primary' })
      } else {
        actions.push({ id: 'stop', style: 'secondary' })
      }
    }
  }

  const botLinks: WireBotLink[] = []
  if (entry.sessionId) {
    botLinks.push({
      key: 'open_session',
      label: sanitizeLine(entry.title, MAX_LABEL_CHARS) || 'Work session',
      meta: sanitizeLine(entry.projectName, 60),
      kind: 'session',
      clickable: true,
    })
  }

  const status: WireReviewStatus =
    waits || stuck
      ? 'pending'
      : discarded
        ? 'declined'
        : merged || delivery.cleanedAt !== undefined
          ? 'applied'
          : 'info'

  const review: WireReview = {
    kind: 'bot_delivery',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      requestId: entry.requestId,
      sessionId: entry.sessionId,
      delivery: {
        summary: delivery.summary,
        rule: delivery.rule,
        base: delivery.base,
        steps: delivery.steps,
        held: delivery.held === true,
        choice: delivery.choice ?? null,
        cleanedAt: delivery.cleanedAt ?? null,
        empty: empty,
        stoppedAt: delivery.stoppedAt ?? null,
        passedAt: delivery.passedAt ?? null,
        reportedAt: delivery.reportedAt,
      },
    }),
    risk: stuck ? 'high' : waits ? 'caution' : 'info',
    op: waits ? 'choose' : canHold ? (delivery.held ? 'held' : 'pipeline') : 'settled',
    summary: sanitizeLine(delivery.summary || entry.title, MAX_SUMMARY_CHARS),
    rows,
    botDelivery: {
      ...(baseShort ? { base: baseShort } : {}),
      ...(waits ? { waits: true } : {}),
      ...(canHold ? { canHold: true } : {}),
      ...(delivery.held ? { held: true } : {}),
      ...(diffSummary ? { diffSummary } : {}),
      ...(checks.length > 0 ? { checks } : {}),
      ...(delivery.checksMs && delivery.checksMs > 0 ? { checksMs: delivery.checksMs } : {}),
      ...(steps.length > 0 ? { steps } : {}),
      ...(delivery.rule ? { rule: sanitizeLine(delivery.rule, 240) } : {}),
      ...(showNoRule ? { noRule: true } : {}),
      ...(stuck ? { stuckStep: stuck.step.kind, stuckFailed: stuck.failed } : {}),
    },
    ...(botLinks.length > 0 ? { botLinks } : {}),
    actions,
  }
  return {
    title: sanitizeLine(`Bot delivery · ${entry.title}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotWorkRequest(
  entry: BotWorkRequestEntry,
  scope?: ComputerReviewScope,
): ProjectedReviewEntry {
  const pending = entry.permission !== null
  const perm = entry.permission
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Work session', entry.workSessionTitle)
  pushRow(rows, 'Agent', entry.workAgentId)
  if (entry.workHostName) pushRow(rows, 'Host', entry.workHostName)
  pushRow(rows, 'Tool', `${entry.toolTitle} (${entry.toolKind})`)
  if (entry.locations.length > 0) {
    const locs = entry.locations
      .slice(0, 6)
      .map((l) => {
        const name = safePathBasename(l.path)
        return l.line !== undefined ? `${name}:${l.line}` : name
      })
      .filter(Boolean)
    if (locs.length > 0) pushRow(rows, 'Locations', locs.join(', '), { mono: true })
  }
  const reason = entry.reason || perm?.reason
  if (reason) pushRow(rows, 'Reason', reason)
  if (entry.rawInput) {
    pushRow(rows, 'Input', sanitizeCommandOrTarget(entry.rawInput), { mono: true })
  }

  const isDestructive = perm?.risk === 'destructive'
  const planPreview = perm?.plan?.markdown
    ? sanitizeMultiline(perm.plan.markdown, MAX_PREVIEW_CHARS)
    : { text: '', truncated: false }
  const hasRejectOption = Boolean(
    perm?.options.some((o) => o.kind === 'reject_once' || o.kind === 'reject_always'),
  )
  const hasAllowOnceOption = Boolean(perm?.options.some((o) => o.kind === 'allow_once'))

  const workOptions: WireWorkOption[] = []
  let workQuestions: WireWorkQuestion[] | undefined
  let workElicitation: WireWorkElicitation | undefined
  let incomplete = false
  let op: string = entry.toolKind
  let summaryText = 'Work request settled'
  let warningText: string | undefined

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined

  if (pending && perm) {
    if (perm.questions && perm.questions.length > 0) {
      op = 'questions'
      if (perm.questions.length > 16) {
        incomplete = true
      } else {
        const projectedQs: WireWorkQuestion[] = []
        for (const q of perm.questions) {
          if (q.options.length > 16) {
            incomplete = true
            break
          }
          projectedQs.push({
            header: sanitizeLine(q.header, 80) || 'Question',
            question: sanitizeLine(q.question, 320),
            multiSelect: q.multiSelect === true,
            options: q.options.map((o) => ({
              label: sanitizeLine(o.label, 120),
              ...(o.description ? { description: sanitizeLine(o.description, 200) } : {}),
            })),
            allowsText: q.allowsText === true,
            secret: q.secret === true,
          })
        }
        if (!incomplete && projectedQs.length > 0) {
          workQuestions = projectedQs
        }
      }
      summaryText = `Answer ${perm.questions.length} escalated question${perm.questions.length === 1 ? '' : 's'} from ${sanitizeLine(entry.workSessionTitle, 60)}.`
      if (incomplete || !workQuestions) {
        unsupported = 'incomplete_scope'
      } else {
        actions.push({ id: 'submit', style: 'primary' })
      }
      if (hasRejectOption) actions.push({ id: 'decline', style: 'secondary' })
    } else if (perm.elicitation?.kind === 'form') {
      op = 'elicitation_form'
      const form = perm.elicitation
      pushRow(rows, 'MCP server', sanitizeLine(form.server, 80))
      if (form.fields.length > 32) {
        incomplete = true
      } else {
        const projectedFields: WireWorkFormField[] = []
        for (const f of form.fields) {
          const title = sanitizeLine(f.title || f.key, 100)
          const description = f.description ? sanitizeLine(f.description, 220) : undefined
          if (f.type === 'text') {
            projectedFields.push({
              key: f.key,
              title,
              ...(description ? { description } : {}),
              required: f.required,
              fieldType: 'text',
              ...(f.format ? { format: f.format } : {}),
              ...(f.default !== undefined ? { defaultText: sanitizeLine(f.default, 240) } : {}),
              ...(f.minLength !== undefined ? { minLength: f.minLength } : {}),
              ...(f.maxLength !== undefined ? { maxLength: f.maxLength } : {}),
            })
          } else if (f.type === 'number') {
            projectedFields.push({
              key: f.key,
              title,
              ...(description ? { description } : {}),
              required: f.required,
              fieldType: f.integer ? 'integer' : 'number',
              ...(f.default !== undefined ? { defaultText: String(f.default) } : {}),
              ...(f.minimum !== undefined ? { min: f.minimum } : {}),
              ...(f.maximum !== undefined ? { max: f.maximum } : {}),
            })
          } else if (f.type === 'boolean') {
            projectedFields.push({
              key: f.key,
              title,
              ...(description ? { description } : {}),
              required: f.required,
              fieldType: 'boolean',
              ...(f.default !== undefined ? { defaultBool: f.default } : {}),
            })
          } else if (f.type === 'choice') {
            projectedFields.push({
              key: f.key,
              title,
              ...(description ? { description } : {}),
              required: f.required,
              fieldType: 'choice',
              choices: f.choices.slice(0, 24).map((c) => ({
                value: c.value,
                label: sanitizeLine(c.label || c.value, 100),
              })),
              ...(f.default !== undefined ? { defaultText: f.default } : {}),
            })
          } else if (f.type === 'choices') {
            projectedFields.push({
              key: f.key,
              title,
              ...(description ? { description } : {}),
              required: f.required,
              fieldType: 'choices',
              choices: f.choices.slice(0, 24).map((c) => ({
                value: c.value,
                label: sanitizeLine(c.label || c.value, 100),
              })),
              ...(f.default ? { defaultChoices: f.default } : {}),
              ...(f.minItems !== undefined ? { minItems: f.minItems } : {}),
              ...(f.maxItems !== undefined ? { maxItems: f.maxItems } : {}),
            })
          }
        }
        workElicitation = {
          kind: 'form',
          server: sanitizeLine(form.server, 80),
          message: sanitizeLine(form.message, 320),
          fields: projectedFields,
        }
      }
      summaryText =
        sanitizeLine(form.message, MAX_SUMMARY_CHARS) ||
        `Fill in MCP form from ${sanitizeLine(form.server, 60)}.`
      if (incomplete || !workElicitation) {
        unsupported = 'incomplete_scope'
      } else {
        actions.push({ id: 'submit', style: 'primary' })
      }
      if (hasRejectOption) actions.push({ id: 'decline', style: 'secondary' })
    } else if (perm.elicitation?.kind === 'url') {
      op = 'elicitation_url'
      const elic = perm.elicitation
      const origin = safeOriginOnly(elic.url)
      const canOpen = Boolean(origin && hasAllowOnceOption && scope?.canOpenExternalUrl !== false)
      pushRow(rows, 'MCP server', sanitizeLine(elic.server, 80))
      if (origin) pushRow(rows, 'Authorization origin', origin, { mono: true })
      workElicitation = {
        kind: 'url',
        server: sanitizeLine(elic.server, 80),
        message: sanitizeLine(elic.message, 320),
        ...(origin ? { origin } : {}),
        canOpen,
      }
      summaryText =
        sanitizeLine(elic.message, MAX_SUMMARY_CHARS) ||
        `Open ${origin ?? 'external authorization page'} in your browser?`
      if (canOpen) {
        actions.push({ id: 'use', style: 'primary' })
      } else {
        unsupported = origin ? 'unsupported_kind' : 'incomplete_scope'
        warningText = origin
          ? 'Opening external authorization links is unavailable in this workspace; you can decline.'
          : 'Authorization URL has an invalid or unsafe origin and cannot be opened.'
      }
      if (hasRejectOption) actions.push({ id: 'decline', style: 'secondary' })
    } else {
      op = perm.plan ? 'plan' : entry.toolKind
      for (const opt of perm.options.slice(0, 8)) {
        if (isDestructive && opt.kind === 'allow_always') continue
        const label = sanitizeLine(opt.name, 80)
        if (!opt.id || !label) continue
        workOptions.push({
          id: opt.id,
          label,
          kind: opt.kind,
          ...(opt.description ? { description: sanitizeLine(opt.description, 160) } : {}),
          ...(opt.preferred ? { preferred: true } : {}),
          ...(opt.note ? { note: true } : {}),
        })
      }
      summaryText = perm.plan
        ? 'Review and respond to the escalated plan.'
        : 'Respond to this escalated tool permission request.'
      if (isDestructive) {
        warningText = 'Destructive action requested. Permanent allow is disabled.'
      } else if (planPreview.truncated) {
        warningText = 'Plan preview is clipped; open the work session to read the full plan.'
      }
      if (workOptions.length === 0) {
        unsupported = 'incomplete_scope'
        if (hasRejectOption) actions.push({ id: 'decline', style: 'secondary' })
      } else {
        actions.push({ id: 'pick', style: isDestructive ? 'danger' : 'primary' })
      }
    }
  }

  const res = entry.permissionResult
  const status: WireReviewStatus = pending
    ? 'pending'
    : res === 'cancelled' || res === 'withdrawn'
      ? 'ended'
      : typeof res === 'object' &&
          res !== null &&
          (res.kind === 'reject_once' || res.kind === 'reject_always')
        ? 'declined'
        : 'applied'

  if (!pending) {
    if (res === 'cancelled') {
      summaryText = 'Request cancelled'
    } else if (res === 'withdrawn') {
      summaryText = 'Request withdrawn'
    } else if (typeof res === 'object' && res !== null) {
      if (res.questions && res.questions.length > 0) {
        summaryText = `Answered ${res.questions.length} question${res.questions.length === 1 ? '' : 's'}`
      } else if (res.kind === 'reject_once' || res.kind === 'reject_always') {
        summaryText = res.name ? `Declined (${sanitizeLine(res.name, 60)})` : 'Declined'
      } else {
        summaryText = res.name ? `Approved (${sanitizeLine(res.name, 60)})` : 'Approved'
      }
    }
  }

  const botLinks: WireBotLink[] = [
    {
      key: 'open_session',
      label: sanitizeLine(entry.workSessionTitle, MAX_LABEL_CHARS) || 'Work session',
      ...(entry.workHostName ? { meta: sanitizeLine(entry.workHostName, 60) } : {}),
      kind: 'session',
      clickable: true,
    },
  ]

  const review: WireReview = {
    kind: 'bot_work_request',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      workSessionId: entry.workSessionId,
      toolTitle: entry.toolTitle,
      toolKind: entry.toolKind,
      permission: perm
        ? {
            requestId: perm.requestId,
            risk: perm.risk ?? null,
            risky: perm.risky === true,
            options: perm.options.map((o) => ({
              id: o.id,
              name: o.name,
              kind: o.kind,
              note: o.note === true,
            })),
            questions: perm.questions ?? null,
            elicitation: perm.elicitation ?? null,
            plan: perm.plan?.markdown ?? null,
          }
        : null,
      permissionResult: entry.permissionResult ?? null,
      canOpenExternalUrl: scope?.canOpenExternalUrl !== false,
    }),
    risk: pending
      ? isDestructive || perm?.risk === 'risky' || perm?.risky || perm?.elicitation?.kind === 'url'
        ? 'high'
        : 'caution'
      : 'info',
    op,
    summary: summaryText,
    rows,
    ...(workOptions.length > 0 ? { workOptions } : {}),
    ...(workQuestions ? { workQuestions } : {}),
    ...(workElicitation ? { workElicitation } : {}),
    ...(botLinks.length > 0 ? { botLinks } : {}),
    ...(planPreview.text ? { preview: planPreview.text } : {}),
    ...(warningText ? { warning: warningText } : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  return {
    title: sanitizeLine(`Bot work request · ${entry.toolTitle}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectGit(entry: GitEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  let title = 'Git milestone'
  let summary = ''
  let gitCommitCount: number | undefined
  switch (entry.event) {
    case 'commit': {
      gitCommitCount = entry.commits.length + entry.more
      title = `Git · ${gitCommitCount} commit${gitCommitCount === 1 ? '' : 's'}`
      for (const c of entry.commits.slice(0, 6)) {
        const label = sanitizeLine(c.oid.slice(0, 7), 7)
        if (!label) continue
        rows.push({
          label,
          value: sanitizeLine(c.subject, MAX_VALUE_CHARS),
          ...(/^(?:[a-f\d]{40}|[a-f\d]{64})$/i.test(c.oid) ? { oid: c.oid } : {}),
          mono: true,
        })
      }
      const more = gitCommitCount - rows.length
      summary = more > 0 ? `+${more} more` : ''
      break
    }
    case 'push':
      gitCommitCount = entry.count
      title = `Git · Pushed ${entry.count}`
      pushRow(rows, 'Upstream', entry.upstream, { mono: true })
      break
    case 'branch':
      title = `Git · Branch ${sanitizeLine(entry.branch, 60)}`
      pushRow(rows, 'Branch', entry.branch, { mono: true })
      break
    case 'pull_request':
      title = 'Git · Pull request'
      pushRow(rows, 'URL', sanitizeUrl(entry.url), { mono: true })
      break
  }
  const review: WireReview = {
    kind: 'git',
    status: 'info',
    digest: computeDigest({ kind: entry.kind, id: entry.id, event: entry.event }),
    risk: 'info',
    op: entry.event,
    ...(gitCommitCount !== undefined ? { gitCommitCount } : {}),
    ...(summary ? { summary } : {}),
    rows,
    actions: [],
  }
  return { title: sanitizeLine(title, MAX_TITLE_CHARS), body: buildBody(review), review }
}

function projectTakeover(entry: TakeoverEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  const limit = entry.atLimit
  if (limit) {
    const from = sanitizeLine(limit.fromAgentName, MAX_LABEL_CHARS) || limit.fromAgentId
    const reason =
      limit.reason === 'disabled'
        ? 'Agent disabled'
        : limit.reason === 'revoked'
          ? 'Sign-in expired'
          : 'Quota reached'
    pushRow(rows, reason, entry.agentId, { before: from })
    const before = limit.fromModelName ?? limit.fromModel
    const model = limit.toModelName ?? limit.toModel
    if (model) pushRow(rows, 'Model', model, before && model !== before ? { before } : undefined)
    if (limit.toEffort)
      pushRow(
        rows,
        'Effort',
        limit.toEffort,
        limit.fromEffort && limit.fromEffort !== limit.toEffort
          ? { before: limit.fromEffort }
          : undefined,
      )
    if (limit.droppedSubagents) pushRow(rows, 'Dropped subagents', String(limit.droppedSubagents))
  } else {
    pushRow(rows, 'Agent', entry.agentId)
  }
  pushRow(rows, 'Turns carried', String(entry.turns))
  if (entry.omitted > 0) pushRow(rows, 'Omitted turns', String(entry.omitted))
  if (entry.roleTitle) pushRow(rows, 'Role', entry.roleTitle)
  if (entry.clearedRoleTitle) pushRow(rows, 'Cleared role', entry.clearedRoleTitle)
  const review: WireReview = {
    kind: 'takeover',
    status: 'info',
    digest: computeDigest({ kind: entry.kind, id: entry.id, agentId: entry.agentId }),
    risk: 'info',
    summary: limit
      ? sanitizeLine(limit.fromAgentName, MAX_LABEL_CHARS) + ' → ' + entry.agentId
      : `Handed over to ${entry.agentId}`,
    rows,
    actions: [],
  }
  return {
    title: sanitizeLine(`Handover · ${entry.agentId}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function safeExternalHttpUrl(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 2048 || /[\p{Cc}\ud800-\udfff]/u.test(trimmed)) return null
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return null
    if (parsed.username !== '' || parsed.password !== '') return null
    return trimmed
  } catch {
    return null
  }
}

function formatTaskDeliveryDuration(ms: number): string | null {
  if (!Number.isFinite(ms) || ms <= 0) return null
  const totalSec = Math.max(1, Math.round(ms / 1000))
  if (totalSec < 60) return `${totalSec}s`
  const totalMin = Math.floor(totalSec / 60)
  const remSec = totalSec % 60
  if (totalMin < 60) return remSec > 0 ? `${totalMin}m ${remSec}s` : `${totalMin}m`
  const hours = Math.floor(totalMin / 60)
  const remMin = totalMin % 60
  return remMin > 0 ? `${hours}h ${remMin}m` : `${hours}h`
}

function projectTaskDelivery(entry: TaskDeliveryEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Status', entry.status)
  pushRow(rows, 'Steps', String(entry.steps))
  const duration = formatTaskDeliveryDuration(entry.durationMs)
  if (duration) {
    pushRow(rows, 'Duration', duration)
  }
  const deliverables = Array.isArray(entry.deliverables) ? entry.deliverables : []
  if (deliverables.length > 0) {
    pushRow(rows, 'Deliverables', String(deliverables.length))
  }
  const botLinks: WireBotLink[] = []
  if (typeof entry.taskId === 'string' && entry.taskId.trim().length > 0) {
    botLinks.push({
      key: 'open_task',
      label: sanitizeLine(entry.title, MAX_LABEL_CHARS) || sanitizeLine(entry.taskId, 64) || 'Task',
      kind: 'task',
      clickable: true,
    })
  }
  for (const [idx, item] of deliverables.slice(0, MAX_SCOPE_ITEMS).entries()) {
    if (!item || typeof item !== 'object') continue
    if (item.kind === 'pull_request') {
      const safeUrl = safeExternalHttpUrl(item.url)
      botLinks.push({
        key: `deliverable:${idx}`,
        label: sanitizeLine(item.url, MAX_LABEL_CHARS) || 'Pull request',
        meta: 'Pull request',
        kind: 'external_url',
        clickable: safeUrl !== null,
      })
    } else if (item.kind === 'document') {
      const validArtifact =
        typeof item.artifactId === 'string' &&
        item.artifactId.trim().length > 0 &&
        !/[\p{Cc}\ud800-\udfff]/u.test(item.artifactId)
      const ver =
        typeof item.version === 'number' && Number.isFinite(item.version) && item.version > 0
          ? `v${Math.trunc(item.version)}`
          : undefined
      botLinks.push({
        key: `deliverable:${idx}`,
        label:
          sanitizeLine(item.title, MAX_LABEL_CHARS) ||
          sanitizeLine(item.artifactId, 64) ||
          'Document',
        ...(ver ? { meta: ver } : {}),
        kind: 'artifact',
        clickable: validArtifact,
      })
    } else if (item.kind === 'link') {
      const safeUrl = safeExternalHttpUrl(item.url)
      const detail = sanitizeLine(item.detail, MAX_LABEL_CHARS)
      botLinks.push({
        key: `deliverable:${idx}`,
        label: sanitizeLine(item.title, MAX_LABEL_CHARS) || sanitizeLine(item.url, MAX_LABEL_CHARS),
        ...(detail ? { meta: detail } : {}),
        kind: 'external_url',
        clickable: safeUrl !== null,
      })
    } else if (item.kind === 'file') {
      const detail = sanitizeLine(item.detail, MAX_LABEL_CHARS)
      botLinks.push({
        key: `deliverable:${idx}`,
        label: sanitizeLine(item.title, MAX_LABEL_CHARS) || 'File',
        ...(detail ? { meta: detail } : {}),
        kind: 'file_deliverable',
        clickable: false,
      })
    }
  }
  if (entry.written && typeof entry.written.agentId === 'string') {
    const writer = sanitizeLine(entry.written.agentId, 60)
    botLinks.push({
      key: 'save_workflow',
      label: 'Save as my workflow',
      ...(writer ? { meta: writer } : {}),
      kind: 'save_workflow',
      clickable: true,
    })
    botLinks.push({
      key: 'publish_workflow',
      label: 'Publish to Marketplace',
      ...(entry.publishAsked !== undefined ? { status: 'Requested' } : {}),
      kind: 'publish_workflow',
      clickable: true,
    })
  }
  const review: WireReview = {
    kind: 'task_delivery',
    status: entry.status === 'done' ? 'applied' : 'ended',
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      taskId: entry.taskId,
      status: entry.status,
      deliverables: deliverables.slice(0, MAX_SCOPE_ITEMS),
      written: entry.written ?? null,
      publishAsked: entry.publishAsked ?? null,
    }),
    risk: 'info',
    op: entry.status,
    summary: sanitizeLine(entry.title, MAX_SUMMARY_CHARS),
    rows,
    actions: [],
    ...(botLinks.length > 0 ? { botLinks } : {}),
  }
  return {
    title: sanitizeLine(`Task · ${entry.title}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function formatBotJobLink(job: BotReceiptJob, index: number): WireBotLink {
  const place = job.workspace ? 'Bot workspace' : sanitizeLine(job.projectName, 60)
  const host = sanitizeLine(job.targetHostName, 40)
  const extra = job.branch ? sanitizeLine(job.branch, 40) : job.level ? job.level : undefined
  const metaParts = [place, host, extra].filter(Boolean)
  if (job.status === 'queued' && job.waitsFor) {
    metaParts.push('Waiting for previous job')
  }
  return {
    key: `job:${index}`,
    label: sanitizeLine(job.title, MAX_LABEL_CHARS) || `Job ${index + 1}`,
    ...(metaParts.length > 0 ? { meta: metaParts.join(' · ') } : {}),
    status: job.status,
    kind: job.sessionId ? 'session' : 'bot',
    clickable: true,
  }
}

const HANDOFF_IMAGE_RE = /\.(png|jpe?g|gif|webp|svg|heic|avif)$/i

function projectBotHandoffResult(
  entry: Extract<ThreadEntry, { kind: 'user' }>,
  handoff: FromHandoff,
): ProjectedReviewEntry {
  const botName = sanitizeLine(handoff.name, 80) || 'Bot'
  const title = sanitizeLine(handoff.title, MAX_TITLE_CHARS) || 'Handoff result'
  const failed = handoff.status === 'failed'
  const tookMs =
    Number.isFinite(handoff.tookMs) && handoff.tookMs > 0 ? Math.round(handoff.tookMs) : 0
  const resultRes = handoff.result
    ? sanitizeMultiline(handoff.result, MAX_CHANNEL_PREVIEW_CHARS)
    : { text: '', truncated: false }
  const files: WireBotHandoffResultFile[] = (handoff.files ?? [])
    .slice(0, FROM_HANDOFF_MAX_FILES)
    .map((file, index) => {
      const name = safePathBasename(file.name) || `file-${index + 1}`
      return {
        index,
        name,
        bytes: Number.isFinite(file.bytes) && file.bytes >= 0 ? Math.round(file.bytes) : 0,
        isImage: HANDOFF_IMAGE_RE.test(name),
      }
    })

  const review: WireReview = {
    kind: 'bot_handoff_result',
    status: failed ? 'failed' : 'applied',
    digest: computeDigest({
      kind: 'bot_handoff_result',
      entryId: entry.id,
      id: handoff.id,
      botId: handoff.botId,
      status: handoff.status,
      title: handoff.title,
      tookMs,
      files: (handoff.files ?? [])
        .slice(0, FROM_HANDOFF_MAX_FILES)
        .map((f) => [f.name, f.path, f.bytes]),
    }),
    risk: 'info',
    op: handoff.status,
    summary: sanitizeLine(`${botName} · ${title}`, MAX_SUMMARY_CHARS),
    rows: [],
    botHandoffResult: {
      botName,
      title,
      failed,
      ...(resultRes.text ? { result: resultRes.text } : {}),
      ...(resultRes.truncated ? { resultTruncated: true } : {}),
      tookMs,
      ...(files.length > 0 ? { files } : {}),
    },
    botLinks: [
      {
        key: 'open_bot',
        label: botName,
        kind: 'bot',
        clickable: true,
      },
    ],
    actions: [],
  }
  return {
    title: sanitizeLine(`${botName} · ${title}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotHandoff(entry: BotHandoffEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Bot', `${entry.botName} (@${entry.botHandle})`)
  pushRow(rows, 'Status', entry.status)
  if (entry.summary) pushRow(rows, 'Summary', entry.summary)
  const promptPreview = sanitizeMultiline(entry.prompt, MAX_PREVIEW_CHARS)

  const botLinks: WireBotLink[] = [
    {
      key: 'open_bot',
      label: sanitizeLine(entry.botName, MAX_LABEL_CHARS) || 'Open Bot',
      meta: entry.botHandle ? `@${sanitizeLine(entry.botHandle, 40)}` : undefined,
      kind: 'bot',
      clickable: true,
    },
  ]
  const dispatches = Array.isArray(entry.dispatches) ? entry.dispatches : []
  for (const [idx, item] of dispatches.slice(0, MAX_SCOPE_ITEMS).entries()) {
    botLinks.push({
      key: `dispatch:${idx}`,
      label: sanitizeLine(item.title, MAX_LABEL_CHARS) || `Work ${idx + 1}`,
      meta: sanitizeLine(item.projectName, 60) || undefined,
      status: item.status,
      kind: 'session',
      clickable: Boolean(item.sessionId),
    })
  }

  const review: WireReview = {
    kind: 'bot_handoff',
    status:
      entry.status === 'failed' ? 'failed' : entry.status === 'completed' ? 'applied' : 'info',
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      status: entry.status,
      title: entry.title ?? null,
      dispatches: dispatches.map((d) => ({
        requestId: d.requestId,
        status: d.status,
        sessionId: d.sessionId,
      })),
    }),
    risk: 'info',
    summary: sanitizeLine(entry.title ?? entry.botName, MAX_SUMMARY_CHARS),
    rows,
    ...(promptPreview.text ? { preview: promptPreview.text } : {}),
    botLinks,
    actions: [],
  }
  return {
    title: sanitizeLine(`Bot handoff · ${entry.botName}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotDispatch(entry: BotDispatchEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  if (entry.targetHostName) pushRow(rows, 'Host', entry.targetHostName)
  pushRow(rows, 'Project', entry.projectName)
  pushRow(rows, 'Agent', [entry.agentId, entry.model].filter(Boolean).join(' · '))
  pushRow(rows, 'Status', entry.status)
  if (entry.branch) pushRow(rows, 'Branch', entry.branch, { mono: true })
  if (entry.sourceKind) {
    pushRow(
      rows,
      'Source',
      entry.sourceLabel ? `${entry.sourceKind} · ${entry.sourceLabel}` : entry.sourceKind,
    )
  }
  if (entry.summary && entry.status !== 'waiting_host') pushRow(rows, 'Summary', entry.summary)
  if (entry.error) pushRow(rows, 'Error', entry.error)
  if (entry.repliedAt) pushRow(rows, 'External reply', 'Replied to external channel')

  const canRetry =
    entry.status === 'waiting_host' ||
    entry.status === 'failed' ||
    entry.status === 'approval_timeout'
  const canStop =
    entry.status === 'waiting_host' ||
    entry.status === 'approval_timeout' ||
    entry.status === 'queued' ||
    entry.status === 'running' ||
    entry.status === 'waiting_user'

  const actions: WireReviewAction[] = []
  if (canRetry) actions.push({ id: 'confirm', style: 'primary' })
  if (canStop) actions.push({ id: 'stop', style: 'danger' })

  const botLinks: WireBotLink[] = []
  if (entry.sessionId) {
    botLinks.push({
      key: 'open_session',
      label: sanitizeLine(entry.title, MAX_LABEL_CHARS) || 'Open session',
      meta: sanitizeLine(entry.projectName, 60) || undefined,
      status: entry.status,
      kind: 'session',
      clickable: true,
    })
    botLinks.push({
      key: 'copy_session',
      label: 'Copy as my session',
      kind: 'copy_session',
      clickable: true,
    })
  }

  const status: WireReviewStatus =
    entry.status === 'waiting_user'
      ? 'pending'
      : entry.status === 'failed' || Boolean(entry.error)
        ? 'failed'
        : entry.status === 'delivered'
          ? 'applied'
          : entry.status === 'cancelled' || entry.status === 'expired'
            ? 'ended'
            : 'info'

  const review: WireReview = {
    kind: 'bot_dispatch',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      requestId: entry.requestId,
      sessionId: entry.sessionId,
      status: entry.status,
      error: entry.error,
    }),
    risk:
      entry.status === 'waiting_user'
        ? 'caution'
        : entry.status === 'failed' || entry.status === 'approval_timeout'
          ? 'high'
          : 'info',
    op: entry.status,
    summary: sanitizeLine(entry.title, MAX_SUMMARY_CHARS),
    rows,
    ...(entry.status === 'waiting_host'
      ? { warning: 'Target computer is offline; request is saved and will dispatch when online.' }
      : {}),
    ...(botLinks.length > 0 ? { botLinks } : {}),
    actions,
  }
  return {
    title: sanitizeLine(`Bot dispatch · ${entry.title}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotReceipt(entry: BotReceiptEntry): ProjectedReviewEntry | null {
  const jobs = Array.isArray(entry.jobs) ? entry.jobs : []
  if (jobs.length === 0) return null
  const botLinks = jobs.slice(0, MAX_SCOPE_ITEMS).map((job, idx) => formatBotJobLink(job, idx))
  const rows: WireReviewRow[] = []
  if (jobs.length > MAX_SCOPE_ITEMS) {
    pushRow(rows, 'Jobs', `${jobs.length} total (showing first ${MAX_SCOPE_ITEMS})`)
  }
  const review: WireReview = {
    kind: 'bot_receipt',
    status: 'info',
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      jobs: jobs.map((j) => ({
        requestId: j.requestId,
        status: j.status,
        sessionId: j.sessionId,
      })),
    }),
    risk: 'info',
    summary: `Dispatched ${jobs.length} job${jobs.length === 1 ? '' : 's'}`,
    rows,
    botLinks,
    actions: [],
  }
  return {
    title: sanitizeLine(`Bot jobs · ${jobs.length}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotNotice(entry: BotNoticeEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  const sourceType =
    entry.sourceKind === 'webhook'
      ? 'Webhook'
      : entry.sourceKind === 'routine'
        ? 'Routine'
        : 'Channel'
  pushRow(rows, 'Source', `${sourceType} · ${entry.sourceLabel}`)
  if (entry.senderLabel) pushRow(rows, 'From', entry.senderLabel)
  if (entry.asked) pushRow(rows, 'Request', entry.asked)
  if (entry.job.level) pushRow(rows, 'Level', entry.job.level)
  const outside = entry.sourceKind === 'channel' || entry.sourceKind === 'webhook'
  if (outside) pushRow(rows, 'Origin', 'External trigger (visible only to you, not sent to Bot)')

  const botLinks = [formatBotJobLink(entry.job, 0)]
  const review: WireReview = {
    kind: 'bot_notice',
    status: 'info',
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      requestId: entry.requestId,
      sourceKind: entry.sourceKind,
      sourceLabel: entry.sourceLabel,
      job: {
        requestId: entry.job.requestId,
        status: entry.job.status,
        sessionId: entry.job.sessionId,
      },
    }),
    risk: 'info',
    op: entry.sourceKind,
    summary: sanitizeLine(`${sourceType} · ${entry.sourceLabel}`, MAX_SUMMARY_CHARS),
    rows,
    botLinks,
    actions: [],
  }
  return {
    title: sanitizeLine(`Bot trigger · ${entry.sourceLabel}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotEvent(entry: BotEventEntry): ProjectedReviewEntry {
  const review: WireReview = {
    kind: 'bot_event',
    status: 'info',
    digest: computeDigest({ kind: entry.kind, id: entry.id, event: entry.event }),
    risk: 'info',
    op: entry.event,
    summary: sanitizeLine(`${entry.botName} ${entry.event}`, MAX_SUMMARY_CHARS),
    rows: [],
    actions: [],
  }
  return {
    title: sanitizeLine(`Bot · ${entry.botName} ${entry.event}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectRemoteDelegation(entry: RemoteDelegationEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Computer', entry.targetHostName)
  if (entry.targetProjectName) pushRow(rows, 'Project', entry.targetProjectName)
  pushRow(rows, 'Agent', entry.targetAgentName)
  if (entry.outcome) pushRow(rows, 'Outcome', entry.outcome)
  if (entry.summary) pushRow(rows, 'Summary', entry.summary)
  const review: WireReview = {
    kind: 'remote_delegation',
    status:
      entry.outcome === 'failed' ? 'failed' : entry.outcome === 'completed' ? 'applied' : 'info',
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      phase: entry.phase,
      outcome: entry.outcome ?? null,
    }),
    risk: 'info',
    op: entry.phase,
    summary: sanitizeLine(entry.targetTitle, MAX_SUMMARY_CHARS),
    rows,
    actions: [],
  }
  return {
    title: sanitizeLine(`Remote · ${entry.targetHostName}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectPluginDenial(entry: PluginDenialEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Plugin', entry.plugin)
  pushRow(rows, 'Request', sanitizeCommandOrTarget(entry.request), { mono: true })
  if (entry.reason) pushRow(rows, 'Reason', entry.reason)
  const review: WireReview = {
    kind: 'plugin_denial',
    status: 'declined',
    digest: computeDigest({ kind: entry.kind, id: entry.id }),
    risk: 'caution',
    summary: sanitizeLine(`Denied by ${entry.plugin}`, MAX_SUMMARY_CHARS),
    rows,
    actions: [],
  }
  return {
    title: sanitizeLine(`Plugin denied · ${entry.plugin}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

export const reviewProjectHelpers: GenUiProjectHelpers = {
  sanitizeLine,
  sanitizeMultiline,
  computeDigest,
  buildBody,
  pushRow,
}

/**
 * Projects non-tool ThreadEntry approvals, artifacts, and milestones into safe GPUI cards.
 * Returns null for ordinary messages, tools, permissions, thoughts, plans, notices, and compactions.
 */
export interface ComputerReviewScope {
  sessionId: string
  generation: number | undefined
  canEnableComputerUse?: boolean
  canSubmitProblemReport?: boolean
  canOpenFileAccessSettings?: boolean
  canOpenExternalUrl?: boolean
  allowLocalHtmlWindow?: boolean
  platform?: NodeJS.Platform
}

export function projectReviewEntry(
  entry: ThreadEntry,
  scope?: ComputerReviewScope,
): ProjectedReviewEntry | null {
  switch (entry.kind) {
    case 'user': {
      const handoff = sessionReportFrom(entry)?.handoff ?? entry.from?.handoff
      return handoff ? projectBotHandoffResult(entry, handoff) : null
    }
    case 'genui':
      return projectGenUiEntry(entry, reviewProjectHelpers, {
        allowLocalHtmlWindow: scope?.allowLocalHtmlWindow,
      })
    case 'decision':
      return projectDecisionEntry(entry, reviewProjectHelpers)
    case 'settings_change':
      return projectSettingsChange(entry)
    case 'memory':
      return projectMemory(entry)
    case 'routine_change':
      return projectRoutineChange(entry)
    case 'bot_change':
      return projectBotChange(entry)
    case 'project_mcp':
      return projectProjectMcp(entry)
    case 'mcp_change':
      return projectMcpChange(entry)
    case 'extension_change':
      return projectExtensionChange(entry)
    case 'artifact':
      return projectArtifact(entry)
    case 'control_ask':
      return projectControlAsk(entry)
    case 'surface_access':
      return projectSurfaceAccess(entry)
    case 'device_access':
      return projectDeviceAccess(entry)
    case 'computer_app':
      return projectComputerApp(entry, scope)
    case 'computer_setup':
      return projectComputerSetup(entry, scope)
    case 'browser_origin':
      return projectBrowserOrigin(entry)
    case 'file_access':
      return projectFileAccess(entry, scope)
    case 'problem_report':
      return projectProblemReport(entry, scope)
    case 'project_hooks':
      return projectProjectHooks(entry)
    case 'bot_target_access':
      return projectBotTargetAccess(entry)
    case 'bot_ssh_access':
      return projectBotSshAccess(entry)
    case 'ssh_access':
      return projectSshAccess(entry)
    case 'ssh_exec':
      return projectSshExec(entry)
    case 'ssh_alert':
      return projectSshAlert(entry)
    case 'market_publish':
      return projectMarketPublish(entry)
    case 'bot_channel_reply':
      return projectBotChannelReply(entry)
    case 'bot_delivery':
      return projectBotDelivery(entry)
    case 'bot_work_request':
      return projectBotWorkRequest(entry, scope)
    case 'git':
      return projectGit(entry)
    case 'takeover':
      return projectTakeover(entry)
    case 'task_delivery':
      return projectTaskDelivery(entry)
    case 'bot_handoff':
      return projectBotHandoff(entry)
    case 'bot_dispatch':
      return projectBotDispatch(entry)
    case 'bot_receipt':
      return projectBotReceipt(entry)
    case 'bot_notice':
      return projectBotNotice(entry)
    case 'bot_event':
      return projectBotEvent(entry)
    case 'remote_delegation':
      return projectRemoteDelegation(entry)
    case 'plugin_denial':
      return projectPluginDenial(entry)
    default:
      return null
  }
}
