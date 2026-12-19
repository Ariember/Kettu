// Strict whitelist projection of non-tool ThreadEntry approvals, artifacts, and milestones
// for GPUI --live mode. Never forwards raw entry payloads, absolute paths, credentials, or
// host-internal identifiers to the UI.
import { createHash } from 'node:crypto'
import type { BotGrant } from '@shared/bots'
import type { McpSwitchTarget } from '@shared/mcp-switch'
import type { Schedule } from '@shared/routines'
import type {
  ArtifactEntry,
  BotChangeEntry,
  BotChannelReplyEntry,
  BotDeliveryEntry,
  BotDispatchEntry,
  BotEventEntry,
  BotHandoffEntry,
  BotSshAccessEntry,
  BotTargetAccessEntry,
  BotWorkRequestEntry,
  BrowserOriginEntry,
  ComputerAppEntry,
  ComputerSetupEntry,
  ControlAskEntry,
  DeviceAccessEntry,
  ExtensionChangeEntry,
  FileAccessEntry,
  GitEntry,
  MarketPublishEntry,
  McpChangeEntry,
  MemoryWriteEntry,
  PluginDenialEntry,
  ProblemReportEntry,
  ProjectHooksEntry,
  ProjectMcpEntry,
  RemoteDelegationEntry,
  RoutineCardFields,
  RoutineChangeEntry,
  SettingsChangeEntry,
  SshAccessEntry,
  SshAlertEntry,
  SshExecEntry,
  SurfaceAccessEntry,
  TakeoverEntry,
  TaskDeliveryEntry,
  ThreadEntry,
} from '@shared/thread'
import { projectDecisionEntry, type WireReviewOption } from './review-decisions'
import { projectGenUiEntry, type GenUiProjectHelpers, type WireGenUi } from './review-genui'

export type { WireReviewOption } from './review-decisions'
export type {
  WireGenUi,
  WireGenUiField,
  WireGenUiFieldKind,
  WireGenUiOption,
  WireGenUiSubmitAction,
} from './review-genui'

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
  | 'bot_dispatch'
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
  confirm?: boolean
}

export interface WireReviewRow {
  label: string
  value: string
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
  version?: number
  summary?: string
  rows: WireReviewRow[]
  options?: WireReviewOption[]
  genui?: WireGenUi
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
const MAX_SCOPE_ITEMS = 16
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
      actions.push({ id: 'change', style: 'primary', confirm: true })
    }
    actions.push({ id: 'keep', style: 'secondary' })
  } else if (entry.outcome?.kind === 'changed' && !entry.outcome.undone && !entry.outcome.stale) {
    actions.push({ id: 'undo', style: 'secondary', confirm: true })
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
    ? sanitizeMultiline(entry.draft.body, MAX_PREVIEW_CHARS)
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
        confirm: true,
      })
    }
    actions.push({ id: 'skip', style: 'secondary' })
  } else if (entry.status === 'written' && entry.undo !== null) {
    actions.push({ id: 'undo', style: 'secondary', confirm: true })
  }

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    layer: entry.layer,
    action: entry.action,
    status: entry.status,
    hasUndo: entry.undo !== null,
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
    summary: `${layerLabel} memory · ${itemTitle || entry.action}`,
    rows,
    ...(bodyRes.text ? { preview: bodyRes.text } : {}),
    ...(pending && entry.layer === 'global'
      ? { warning: 'Global memory applies across all projects.' }
      : {}),
    actions,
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
        confirm: true,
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
  if (pending && rolePreview.truncated) incomplete = true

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
        confirm: true,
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

  if (files.length > 0) {
    pushRow(
      rows,
      'Config files',
      files
        .slice(0, MAX_PROJECT_FILES)
        .map((f) => safeRelativeFile(f))
        .filter(Boolean)
        .join(', '),
      { mono: true },
    )
  }

  const totalCount = servers.length + items.length
  let incomplete =
    !entry.notice &&
    (totalCount === 0 || totalCount > MAX_PROJECT_MCP_ITEMS || files.length > MAX_PROJECT_FILES)

  for (const server of servers.slice(0, MAX_PROJECT_MCP_ITEMS)) {
    const name = sanitizeLine(server.name, MAX_LABEL_CHARS)
    const target = sanitizeCommandOrTarget(server.target)
    if (!name) {
      incomplete = true
      continue
    }
    pushRow(rows, `MCP · ${name}`, target || name, { mono: true })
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
  }

  if (entry.selfRun && entry.selfRun.length > 0) {
    pushRow(
      rows,
      'Harness-managed',
      entry.selfRun
        .map((s) => sanitizeLine(s, 60))
        .filter(Boolean)
        .join(', '),
    )
  }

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
      actions.push({ id: 'use', style: 'primary', confirm: true })
      actions.push({ id: 'all', style: 'danger', confirm: true })
    }
    actions.push({ id: 'skip', style: 'secondary' })
  }

  const whole = entry.files !== undefined
  const warning = pending
    ? whole
      ? 'Project settings and declared MCP servers run locally with your user permissions. "Allow all" trusts future changes in this folder.'
      : 'Declared project MCP servers run locally with your user permissions.'
    : undefined

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    notice: entry.notice === true,
    decision: entry.decision,
    files: entry.files ?? null,
    servers,
    items,
    selfRun: entry.selfRun ?? null,
  })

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
      actions.push({ id: 'confirm', style: 'primary', confirm: true })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  } else if (
    entry.action === 'switch' &&
    entry.outcome?.kind === 'done' &&
    !entry.outcome.undone &&
    !entry.outcome.stale &&
    (entry.restore?.length ?? 0) > 0
  ) {
    actions.push({ id: 'undo', style: 'secondary', confirm: true })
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
      actions.push({ id: 'confirm', style: 'primary', confirm: true })
    }
    actions.push({ id: 'decline', style: 'secondary' })
  } else if (
    entry.outcome?.kind === 'done' &&
    !entry.outcome.undone &&
    !entry.outcome.stale &&
    (entry.restore?.length ?? 0) > 0
  ) {
    actions.push({ id: 'undo', style: 'secondary', confirm: true })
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
    summary:
      entry.action === 'delete'
        ? 'Deleted artifact'
        : entry.version !== null
          ? `Version ${entry.version}`
          : entry.action,
    rows,
    actions: canOpen ? [{ id: 'open', style: 'secondary' }] : [],
  }

  return { title: `Artifact · ${title}`, body: buildBody(review), review }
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
      outcome: entry.outcome,
    }),
    risk: pending ? 'caution' : 'info',
    op: entry.step,
    summary: pending
      ? 'Interactive handoff step cannot be completed in this desktop view; you may skip it.'
      : `Outcome: ${entry.outcome ?? ''}`,
    rows,
    actions: pending ? [{ id: 'skip', style: 'secondary' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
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
    const fileNames = entry.browserUpload.files
      .slice(0, 8)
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

  const review: WireReview = {
    kind: 'surface_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      surface: entry.surface,
      decision: entry.decision,
      revoked: entry.revoked === true,
    }),
    risk: pending ? 'high' : 'info',
    op: entry.surface,
    summary: pending
      ? 'Granting terminal or browser surface access is disabled here; you may explicitly deny it.'
      : `Access ${entry.revoked ? 'revoked' : (entry.decision ?? '')}`,
    rows,
    ...(pending && (entry.passwords || entry.browserUpload)
      ? { warning: 'High-risk request involving password entry or local file upload.' }
      : {}),
    actions: pending ? [{ id: 'decline', style: 'danger' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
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
      decision: entry.decision,
      revoked: entry.revoked === true,
    }),
    risk: pending ? 'high' : 'info',
    summary: pending
      ? 'Granting mobile device control is disabled here; you may explicitly deny it.'
      : `Device access ${entry.revoked ? 'revoked' : (entry.decision ?? '')}`,
    rows,
    actions: pending ? [{ id: 'decline', style: 'danger' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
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
      ...(grantable ? { scope } : {}),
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
          { id: 'use', style: 'primary', confirm: true },
          { id: 'all', style: 'secondary', confirm: true },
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

function projectComputerSetup(entry: ComputerSetupEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  if (entry.steps.length > 0) pushRow(rows, 'Required setup', entry.steps.join(', '))
  if (entry.done.length > 0) pushRow(rows, 'Completed', entry.done.join(', '))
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
    }),
    risk: pending ? 'caution' : 'info',
    summary: pending
      ? 'Computer-use permissions cannot be enabled from this thread card; you may decline.'
      : `Setup ${entry.outcome ?? ''}`,
    rows,
    actions: pending ? [{ id: 'decline', style: 'secondary' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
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
      origin: entry.origin,
      decision: entry.decision,
    }),
    risk: pending ? 'caution' : 'info',
    summary: pending
      ? 'Browser origin approval is disabled in this desktop view; you may explicitly deny it.'
      : `Origin ${entry.decision ?? ''}`,
    rows,
    actions: pending ? [{ id: 'decline', style: 'danger' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
  }
  return { title: 'Browser site access', body: buildBody(review), review }
}

function projectFileAccess(entry: FileAccessEntry): ProjectedReviewEntry {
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

  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.dismissed || entry.outcome === 'declined'
      ? 'declined'
      : entry.outcome === 'not_applicable'
        ? 'ended'
        : 'applied'

  const review: WireReview = {
    kind: 'file_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      source: entry.source,
      outcome: entry.outcome,
      dismissed: entry.dismissed === true,
    }),
    risk: pending ? 'high' : 'info',
    op: entry.source,
    summary: pending
      ? 'Granting protected OS file access is disabled here; you may decline or dismiss.'
      : `File access ${entry.dismissed ? 'dismissed' : (entry.outcome ?? '')}`,
    rows,
    actions: pending ? [{ id: 'decline', style: 'secondary' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
  }
  return { title: 'Protected file access', body: buildBody(review), review }
}

function projectProblemReport(entry: ProblemReportEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Report', sanitizeLine(entry.title, MAX_VALUE_CHARS) || 'Problem report')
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
      outcome: entry.outcome,
    }),
    risk: pending ? 'caution' : 'info',
    summary: pending
      ? 'Submitting diagnostic reports is disabled in this view; you may skip it.'
      : `Report ${entry.outcome?.kind ?? ''}`,
    rows,
    actions: pending ? [{ id: 'skip', style: 'secondary' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
  }
  return { title: 'Problem report', body: buildBody(review), review }
}

function projectBotTargetAccess(entry: BotTargetAccessEntry): ProjectedReviewEntry {
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Bot', `${entry.botName} (@${entry.botHandle})`)
  pushRow(rows, 'Host', entry.hostName)
  if (entry.requestedProjectName || entry.requestedProjectPath) {
    pushRow(
      rows,
      entry.requestedFolder ? 'Folder' : 'Project',
      entry.requestedProjectName || safePathBasename(entry.requestedProjectPath),
    )
  }
  pushRow(rows, 'Requested level', entry.level ?? 'read')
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
    kind: 'bot_target_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      botId: entry.botId,
      level: entry.level ?? null,
      outcome: entry.outcome,
    }),
    risk: pending ? 'high' : 'info',
    summary: pending
      ? 'Granting Bot target access is not supported in this view; you may decline it here.'
      : `Outcome: ${entry.outcome?.decision ?? ''}`,
    rows,
    actions: pending ? [{ id: 'decline', style: 'danger' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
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
      level: entry.level,
      outcome: entry.outcome,
    }),
    risk: pending ? 'high' : 'info',
    summary: pending
      ? 'Granting Bot SSH access is not supported in this view; you may decline it here.'
      : `Outcome: ${entry.outcome?.decision ?? ''}`,
    rows,
    actions: pending ? [{ id: 'decline', style: 'danger' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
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
  const rows: WireReviewRow[] = []
  pushRow(
    rows,
    'Targets',
    entry.targets
      .slice(0, 8)
      .map((t) => `${sanitizeLine(t.alias, 40)} (${t.tier})`)
      .join(', '),
  )
  if (entry.groupLabel) pushRow(rows, 'Group', entry.groupLabel)
  pushRow(rows, 'Requested level', entry.requestedLevel)
  pushRow(rows, 'Default lease', `${entry.defaultDurationMinutes} min`)
  if (entry.reason) pushRow(rows, 'Reason', entry.reason)
  const status: WireReviewStatus = pending
    ? 'pending'
    : entry.outcome!.kind === 'granted'
      ? entry.outcome!.revoked
        ? 'undone'
        : 'applied'
      : entry.outcome!.kind === 'denied'
        ? 'declined'
        : entry.outcome!.kind

  const review: WireReview = {
    kind: 'ssh_access',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      requestedLevel: entry.requestedLevel,
      targetIds: entry.targets.map((t) => t.id),
      outcome: entry.outcome,
    }),
    risk: pending ? 'high' : 'info',
    summary: pending
      ? 'Granting SSH leases is disabled in this view; you may explicitly deny the request.'
      : `SSH lease ${status}`,
    rows,
    ...(pending
      ? {
          warning:
            'SSH access grants remote host capabilities and is restricted from approval here.',
        }
      : {}),
    actions: pending ? [{ id: 'decline', style: 'danger' }] : [],
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
  }
  return { title: 'Managed SSH access', body: buildBody(review), review }
}

function projectSshExec(entry: SshExecEntry): ProjectedReviewEntry {
  const pendingExec = entry.outcome === null && entry.phase === 'pending_exec'
  const pendingRollout = entry.outcome === null && entry.phase === 'pending_rollout'
  const pending = entry.outcome === null
  const rows: WireReviewRow[] = []
  pushRow(
    rows,
    'Targets',
    entry.targets
      .slice(0, 8)
      .map((t) => `${sanitizeLine(t.alias, 40)} (${t.tier})`)
      .join(', '),
  )
  pushRow(rows, 'Phase', entry.phase)
  if (entry.canaryTargetAlias) {
    pushRow(rows, 'Canary host', sanitizeLine(entry.canaryTargetAlias, 60))
  }
  if (entry.hasProduction) pushRow(rows, 'Environment', 'Includes production hosts')
  if (entry.highRiskMatches.length > 0) {
    pushRow(
      rows,
      'Risk warnings',
      `${entry.highRiskMatches.length} high-risk pattern${entry.highRiskMatches.length === 1 ? '' : 's'} detected`,
    )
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

  const actions: WireReviewAction[] = pendingExec
    ? [{ id: 'decline', style: 'danger' }]
    : pendingRollout
      ? [{ id: 'stop', style: 'danger' }]
      : []

  const review: WireReview = {
    kind: 'ssh_exec',
    status,
    digest: computeDigest({
      kind: entry.kind,
      id: entry.id,
      phase: entry.phase,
      hasProduction: entry.hasProduction,
      targetIds: entry.targets.map((t) => t.id),
      outcome: entry.outcome,
    }),
    risk: pending ? 'high' : 'info',
    op: entry.phase,
    summary: pendingExec
      ? 'Remote SSH command execution is disabled here (raw command hidden); you may deny it.'
      : pendingRollout
        ? 'Continuing SSH rollout is disabled here; you may stop the rollout.'
        : pending
          ? `SSH command ${entry.phase}`
          : `SSH command ${status}`,
    rows,
    ...(pending
      ? {
          warning:
            'Raw SSH command text is withheld for safety; remote execution cannot be approved here.',
        }
      : {}),
    actions,
    ...(pending ? { unsupported: 'unsupported_kind' as const } : {}),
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

function projectMarketPublish(entry: MarketPublishEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Item', `${entry.item.name} (${entry.item.kind})`)
  pushRow(rows, 'Action', entry.action)
  pushRow(rows, 'Visibility', entry.visibility)
  if (entry.version) pushRow(rows, 'Version', entry.version)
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
              : 'pending'
  return projectReadOnlyApproval(
    'market_publish',
    `Marketplace · ${entry.action} ${entry.item.name}`,
    status,
    rows,
    status === 'pending'
      ? 'Marketplace publishing is not executable from this thread card.'
      : `Publish ${status}`,
    { kind: entry.kind, id: entry.id, outcome: entry.outcome },
  )
}

function projectBotChannelReply(entry: BotChannelReplyEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Channel', entry.channelTitle)
  if (entry.chatTitle) pushRow(rows, 'Chat', entry.chatTitle)
  const status: WireReviewStatus =
    entry.state === 'waiting'
      ? 'pending'
      : entry.state === 'sent'
        ? 'applied'
        : entry.state === 'kept'
          ? 'declined'
          : 'failed'
  return projectReadOnlyApproval(
    'bot_channel_reply',
    `Bot reply · ${entry.channelTitle}`,
    status,
    rows,
    status === 'pending'
      ? 'Channel reply approvals are not executable from this thread card.'
      : `Reply ${entry.state}`,
    { kind: entry.kind, id: entry.id, state: entry.state },
    status === 'pending' ? 'caution' : 'info',
  )
}

function projectBotDelivery(entry: BotDeliveryEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Project', entry.projectName)
  if (entry.branch) pushRow(rows, 'Branch', entry.branch, { mono: true })
  return projectReadOnlyApproval(
    'bot_delivery',
    `Bot delivery · ${entry.title}`,
    'info',
    rows,
    'Review delivery in the Bots view.',
    { kind: entry.kind, id: entry.id, requestId: entry.requestId },
    'info',
  )
}

function projectBotWorkRequest(entry: BotWorkRequestEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Work session', entry.workSessionTitle)
  pushRow(rows, 'Tool', entry.toolTitle)
  const status: WireReviewStatus = entry.permission ? 'pending' : 'applied'
  return projectReadOnlyApproval(
    'bot_work_request',
    `Bot work request · ${entry.toolTitle}`,
    status,
    rows,
    status === 'pending'
      ? 'Escalated Bot work requests are not executable from this thread card.'
      : 'Work request settled',
    { kind: entry.kind, id: entry.id, pending: entry.permission !== null },
  )
}

function projectGit(entry: GitEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  let title = 'Git milestone'
  let summary = ''
  switch (entry.event) {
    case 'commit': {
      title = `Git · ${entry.commits.length} commit${entry.commits.length === 1 ? '' : 's'}`
      summary = entry.more > 0 ? `+${entry.more} more` : ''
      for (const c of entry.commits.slice(0, 6)) {
        pushRow(rows, c.oid.slice(0, 7), c.subject, { mono: true })
      }
      break
    }
    case 'push':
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
    ...(summary ? { summary } : {}),
    rows,
    actions: [],
  }
  return { title: sanitizeLine(title, MAX_TITLE_CHARS), body: buildBody(review), review }
}

function projectTakeover(entry: TakeoverEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Agent', entry.agentId)
  pushRow(rows, 'Turns carried', String(entry.turns))
  if (entry.omitted > 0) pushRow(rows, 'Omitted turns', String(entry.omitted))
  if (entry.roleTitle) pushRow(rows, 'Role', entry.roleTitle)
  if (entry.clearedRoleTitle) pushRow(rows, 'Cleared role', entry.clearedRoleTitle)
  const review: WireReview = {
    kind: 'takeover',
    status: 'info',
    digest: computeDigest({ kind: entry.kind, id: entry.id, agentId: entry.agentId }),
    risk: 'info',
    summary: `Handed over to ${entry.agentId}`,
    rows,
    actions: [],
  }
  return {
    title: sanitizeLine(`Handover · ${entry.agentId}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectTaskDelivery(entry: TaskDeliveryEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Status', entry.status)
  pushRow(rows, 'Steps', String(entry.steps))
  if (entry.deliverables.length > 0) {
    pushRow(rows, 'Deliverables', String(entry.deliverables.length))
  }
  const review: WireReview = {
    kind: 'task_delivery',
    status: entry.status === 'done' ? 'applied' : 'ended',
    digest: computeDigest({ kind: entry.kind, id: entry.id, status: entry.status }),
    risk: 'info',
    op: entry.status,
    summary: sanitizeLine(entry.title, MAX_SUMMARY_CHARS),
    rows,
    actions: [],
  }
  return {
    title: sanitizeLine(`Task · ${entry.title}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

function projectBotHandoff(entry: BotHandoffEntry): ProjectedReviewEntry {
  const rows: WireReviewRow[] = []
  pushRow(rows, 'Bot', `${entry.botName} (@${entry.botHandle})`)
  pushRow(rows, 'Status', entry.status)
  if (entry.summary) pushRow(rows, 'Summary', entry.summary)
  const review: WireReview = {
    kind: 'bot_handoff',
    status:
      entry.status === 'failed' ? 'failed' : entry.status === 'completed' ? 'applied' : 'info',
    digest: computeDigest({ kind: entry.kind, id: entry.id, status: entry.status }),
    risk: 'info',
    summary: sanitizeLine(entry.title ?? entry.botName, MAX_SUMMARY_CHARS),
    rows,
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
  pushRow(rows, 'Project', entry.projectName)
  pushRow(rows, 'Agent', [entry.agentId, entry.model].filter(Boolean).join(' · '))
  pushRow(rows, 'Status', entry.status)
  if (entry.branch) pushRow(rows, 'Branch', entry.branch, { mono: true })
  if (entry.summary) pushRow(rows, 'Summary', entry.summary)
  if (entry.error) pushRow(rows, 'Error', entry.error)
  const review: WireReview = {
    kind: 'bot_dispatch',
    status: entry.error ? 'failed' : 'info',
    digest: computeDigest({ kind: entry.kind, id: entry.id, status: entry.status }),
    risk: 'info',
    summary: sanitizeLine(entry.title, MAX_SUMMARY_CHARS),
    rows,
    actions: [],
  }
  return {
    title: sanitizeLine(`Bot dispatch · ${entry.title}`, MAX_TITLE_CHARS),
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
}

export function projectReviewEntry(
  entry: ThreadEntry,
  scope?: ComputerReviewScope,
): ProjectedReviewEntry | null {
  switch (entry.kind) {
    case 'genui':
      return projectGenUiEntry(entry, reviewProjectHelpers)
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
      return projectComputerSetup(entry)
    case 'browser_origin':
      return projectBrowserOrigin(entry)
    case 'file_access':
      return projectFileAccess(entry)
    case 'problem_report':
      return projectProblemReport(entry)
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
      return projectBotWorkRequest(entry)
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
