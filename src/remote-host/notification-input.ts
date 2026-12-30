// Pure validators for host attention, waiting, and live-activity payloads crossed between
// processes. Kept separate from `DeviceNotifications` so callers can parse synchronously without
// loading the APNs or Web Push runtime.

import { attentionBackgroundTasks } from '@shared/attention'
import { parseAttentionParts } from '@shared/attention-parts'
import { t } from '@shared/hosts-text'
import type {
  HostActivityBackground,
  HostActivityFollowData,
  HostActivityFollowTask,
  HostActivityLimit,
  HostActivityRunning,
  HostActivitySessionMeta,
  HostActivitySnapshot,
  HostActivityWaitingMeta,
} from '@shared/host-control'
import type { HostAttention } from '@shared/remote/host-admin'
import {
  MAX_FOLLOW_PATH,
  type FollowStepState,
  type LiveQuickOption,
  type LiveQuickOptions,
  type LiveQuickOptionStyle,
  type PushActions,
} from '@shared/remote/push'
import { cutText } from '@shared/whole-text'
import type { Attention, AttentionKind } from './notifier'

const KINDS: readonly string[] = [
  'permission',
  'turn-ended',
  'error',
  'routine-ended',
  'routine-paused',
  'plan-limit',
] satisfies AttentionKind[]

const MAX_TEXT = 4000
const MAX_FRONT_DEVICES = 1000
const MAX_FOLLOW_ACTIVITY_ITEMS = 2000

const isId = (value: unknown): value is string =>
  typeof value === 'string' && value.length > 0 && value.length <= 200

const isPath = (value: unknown): value is string =>
  typeof value === 'string' &&
  value.length > 0 &&
  value.length <= MAX_FOLLOW_PATH &&
  !value.includes('\0')

const FOLLOW_STEP_STATES = new Set<FollowStepState>([
  'not_reached',
  'waiting',
  'running',
  'needs_you',
  'done',
  'error',
])

function parseStepStates(value: unknown): FollowStepState[] | undefined {
  if (!Array.isArray(value)) return undefined
  const out: FollowStepState[] = []
  for (const item of value.slice(0, 100)) {
    if (typeof item === 'string' && FOLLOW_STEP_STATES.has(item as FollowStepState)) {
      out.push(item as FollowStepState)
    }
  }
  return out.length > 0 ? out : undefined
}

function parseRunningItems(arr: unknown[], limit: number): HostActivityRunning[] {
  const out: HostActivityRunning[] = []
  for (const item of arr.slice(0, limit)) {
    if (typeof item !== 'object' || item === null) continue
    const r = item as Record<string, unknown>
    if (
      !isId(r.sessionId) ||
      !isId(r.agentId) ||
      typeof r.title !== 'string' ||
      typeof r.turnStartedAt !== 'number'
    ) {
      continue
    }
    const planRaw =
      typeof r.plan === 'object' && r.plan !== null ? (r.plan as Record<string, unknown>) : null
    const plan =
      planRaw &&
      typeof planRaw.done === 'number' &&
      typeof planRaw.total === 'number' &&
      planRaw.total > 0
        ? {
            done: planRaw.done,
            total: planRaw.total,
            ...(typeof planRaw.current === 'string' && planRaw.current
              ? { current: cutText(planRaw.current, 200) }
              : {}),
            ...(typeof planRaw.lastCompleted === 'string' && planRaw.lastCompleted
              ? { lastCompleted: cutText(planRaw.lastCompleted, 200) }
              : {}),
          }
        : undefined
    out.push({
      sessionId: r.sessionId,
      agentId: r.agentId,
      title: cutText(r.title, 200),
      turnStartedAt: r.turnStartedAt,
      ...(typeof r.project === 'string' && r.project ? { project: cutText(r.project, 120) } : {}),
      ...(typeof r.body === 'string' && r.body ? { body: cutText(r.body, 300) } : {}),
      ...(typeof r.phase === 'string' && r.phase ? { phase: cutText(r.phase, 40) } : {}),
      ...(typeof r.activityKind === 'string' && r.activityKind
        ? { activityKind: r.activityKind.slice(0, 40) }
        : {}),
      ...(plan ? { plan } : {}),
      ...(typeof r.parentId === 'string' || r.parentId === null ? { parentId: r.parentId } : {}),
      ...(r.waitsOnBackground === true ? { waitsOnBackground: true as const } : {}),
    })
  }
  return out
}

function parseRecentItems(arr: unknown[], limit: number): HostActivityBackground[] {
  const out: HostActivityBackground[] = []
  for (const item of arr.slice(0, limit)) {
    if (typeof item !== 'object' || item === null) continue
    const r = item as Record<string, unknown>
    if (
      !isId(r.sessionId) ||
      !isId(r.agentId) ||
      typeof r.title !== 'string' ||
      typeof r.endedAt !== 'number'
    ) {
      continue
    }
    out.push({
      sessionId: r.sessionId,
      agentId: r.agentId,
      title: cutText(r.title, 200),
      endedAt: r.endedAt,
      ...(typeof r.body === 'string' && r.body ? { body: cutText(r.body, 300) } : {}),
      ...(typeof r.project === 'string' && r.project ? { project: cutText(r.project, 120) } : {}),
      ...(typeof r.workedMs === 'number' && Number.isFinite(r.workedMs) && r.workedMs >= 0
        ? { workedMs: r.workedMs }
        : {}),
      ...(typeof r.changedFiles === 'number' &&
      Number.isInteger(r.changedFiles) &&
      r.changedFiles > 0
        ? { changedFiles: r.changedFiles }
        : {}),
      ...(typeof r.exitCode === 'number' && Number.isInteger(r.exitCode)
        ? { exitCode: r.exitCode }
        : {}),
      ...(typeof r.backgroundTasks === 'number' &&
      Number.isInteger(r.backgroundTasks) &&
      r.backgroundTasks > 0
        ? { backgroundTasks: r.backgroundTasks }
        : {}),
      ...(r.turnOpen === true ? { turnOpen: true as const } : {}),
    })
  }
  return out
}

function parseFollowData(value: unknown): HostActivityFollowData | undefined {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return undefined
  const raw = value as Record<string, unknown>
  const bySession: Record<string, HostActivitySessionMeta> = {}
  if (
    typeof raw.bySession === 'object' &&
    raw.bySession !== null &&
    !Array.isArray(raw.bySession)
  ) {
    let count = 0
    for (const [sid, entry] of Object.entries(raw.bySession as Record<string, unknown>)) {
      if (count >= 2000) break
      if (!isId(sid) || typeof entry !== 'object' || entry === null || Array.isArray(entry)) {
        continue
      }
      const m = entry as Record<string, unknown>
      const steps = parseStepStates(m.steps)
      const meta: HostActivitySessionMeta = {
        ...(isId(m.botId) ? { botId: m.botId } : {}),
        ...(typeof m.botName === 'string' && m.botName ? { botName: cutText(m.botName, 120) } : {}),
        ...(m.botMain === true ? { botMain: true as const } : {}),
        ...(isPath(m.projectPath) ? { projectPath: m.projectPath } : {}),
        ...(m.scratch === true ? { scratch: true as const } : {}),
        ...(isId(m.parentId) ? { parentId: m.parentId } : {}),
        ...(isId(m.taskId) ? { taskId: m.taskId } : {}),
        ...(steps ? { steps } : {}),
        ...(typeof m.pullRequest === 'number' &&
        Number.isSafeInteger(m.pullRequest) &&
        m.pullRequest > 0
          ? { pullRequest: m.pullRequest }
          : {}),
        ...(typeof m.files === 'number' && Number.isSafeInteger(m.files) && m.files > 0
          ? { files: m.files }
          : {}),
        ...(typeof m.lastLine === 'string' && m.lastLine
          ? { lastLine: cutText(m.lastLine, 300) }
          : {}),
        ...(m.failed === true ? { failed: true as const } : {}),
        ...(typeof m.endedAt === 'number' && Number.isFinite(m.endedAt) && m.endedAt >= 0
          ? { endedAt: m.endedAt }
          : {}),
        ...(typeof m.scheduled === 'number' && Number.isSafeInteger(m.scheduled) && m.scheduled > 0
          ? { scheduled: m.scheduled }
          : {}),
        ...(typeof m.nextScheduledAt === 'number' &&
        Number.isFinite(m.nextScheduledAt) &&
        m.nextScheduledAt >= 0
          ? { nextScheduledAt: m.nextScheduledAt }
          : {}),
      }
      if (Object.keys(meta).length > 0) {
        bySession[sid] = meta
        count++
      }
    }
  }
  let sessions: string[] | undefined
  if (Array.isArray(raw.sessions)) {
    sessions = []
    for (const item of raw.sessions.slice(0, 10_000)) {
      if (isId(item)) sessions.push(item)
    }
  }
  let bots: NonNullable<HostActivityFollowData['bots']> | undefined
  if (typeof raw.bots === 'object' && raw.bots !== null && !Array.isArray(raw.bots)) {
    bots = {}
    let count = 0
    for (const [botId, entry] of Object.entries(raw.bots as Record<string, unknown>)) {
      if (count >= 500) break
      if (!isId(botId) || typeof entry !== 'object' || entry === null || Array.isArray(entry)) {
        continue
      }
      const b = entry as Record<string, unknown>
      if (typeof b.name !== 'string') continue
      bots[botId] = {
        name: cutText(b.name, 120),
        ...(isId(b.mainSessionId) ? { mainSessionId: b.mainSessionId } : {}),
        ...(b.paused === true ? { paused: true as const } : {}),
      }
      count++
    }
  }
  let projects: NonNullable<HostActivityFollowData['projects']> | undefined
  if (typeof raw.projects === 'object' && raw.projects !== null && !Array.isArray(raw.projects)) {
    projects = {}
    let count = 0
    for (const [projectPath, entry] of Object.entries(raw.projects as Record<string, unknown>)) {
      if (count >= 1000) break
      if (
        !isPath(projectPath) ||
        typeof entry !== 'object' ||
        entry === null ||
        Array.isArray(entry)
      ) {
        continue
      }
      const p = entry as Record<string, unknown>
      if (typeof p.name !== 'string') continue
      projects[projectPath] = { name: cutText(p.name, 120) }
      count++
    }
  }
  let tasks: Record<string, HostActivityFollowTask> | undefined
  if (typeof raw.tasks === 'object' && raw.tasks !== null && !Array.isArray(raw.tasks)) {
    tasks = {}
    let count = 0
    for (const [taskId, entry] of Object.entries(raw.tasks as Record<string, unknown>)) {
      if (count >= 500) break
      if (!isId(taskId) || typeof entry !== 'object' || entry === null || Array.isArray(entry)) {
        continue
      }
      const t = entry as Record<string, unknown>
      if (typeof t.title !== 'string' || (t.status !== 'running' && t.status !== 'done')) continue
      const steps = parseStepStates(t.steps)
      const sessionIds = Array.isArray(t.sessionIds)
        ? t.sessionIds.slice(0, 100).filter(isId)
        : undefined
      tasks[taskId] = {
        title: cutText(t.title, 200),
        ...(isPath(t.projectPath) ? { projectPath: t.projectPath } : {}),
        status: t.status,
        ...(t.needsYou === true ? { needsYou: true as const } : {}),
        ...(t.error === true ? { error: true as const } : {}),
        ...(steps ? { steps } : {}),
        ...(typeof t.done === 'number' && Number.isSafeInteger(t.done) && t.done >= 0
          ? { done: t.done }
          : {}),
        ...(typeof t.total === 'number' && Number.isSafeInteger(t.total) && t.total > 0
          ? { total: t.total }
          : {}),
        ...(typeof t.line === 'string' && t.line ? { line: cutText(t.line, 300) } : {}),
        ...(typeof t.since === 'number' && Number.isFinite(t.since) && t.since >= 0
          ? { since: t.since }
          : {}),
        ...(typeof t.endedAt === 'number' && Number.isFinite(t.endedAt) && t.endedAt >= 0
          ? { endedAt: t.endedAt }
          : {}),
        ...(sessionIds && sessionIds.length > 0 ? { sessionIds } : {}),
      }
      count++
    }
  }
  const running = Array.isArray(raw.running)
    ? parseRunningItems(raw.running, MAX_FOLLOW_ACTIVITY_ITEMS)
    : []
  const background = Array.isArray(raw.background)
    ? parseRecentItems(raw.background, MAX_FOLLOW_ACTIVITY_ITEMS)
    : []
  if (
    Object.keys(bySession).length === 0 &&
    running.length === 0 &&
    background.length === 0 &&
    sessions === undefined &&
    bots === undefined &&
    projects === undefined &&
    tasks === undefined
  ) {
    return undefined
  }
  return {
    bySession,
    ...(running.length > 0 ? { running } : {}),
    ...(background.length > 0 ? { background } : {}),
    ...(sessions !== undefined ? { sessions } : {}),
    ...(bots !== undefined ? { bots } : {}),
    ...(projects !== undefined ? { projects } : {}),
    ...(tasks !== undefined ? { tasks } : {}),
  }
}

function parseAnswer(value: unknown): { optionId: string; label: string } | null {
  if (typeof value !== 'object' || value === null) return null
  const { optionId, name } = value as Record<string, unknown>
  return isId(optionId) && typeof name === 'string' && name.length > 0 && name.length <= 200
    ? { optionId, label: name }
    : null
}

const ACTION_KINDS = new Set(['execute', 'edit', 'review', 'question'])
const OPTION_STYLES = new Set<LiveQuickOptionStyle>(['normal', 'recommended', 'allow', 'deny'])

/** Validates cross-process Live Activity quick options, capping to 3 items and bounded strings. */
function parseQuickOptions(value: unknown): LiveQuickOptions | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null
  const raw = value as Record<string, unknown>
  if (raw.target !== 'question' && raw.target !== 'permission') return null
  const rawItems = Array.isArray(raw.items) ? raw.items : []
  const items: LiveQuickOption[] = []
  for (const entry of rawItems.slice(0, 3)) {
    if (typeof entry !== 'object' || entry === null) continue
    const item = entry as Record<string, unknown>
    if (!isId(item.id) || typeof item.label !== 'string') continue
    const label = cutText(item.label.trim(), 80)
    if (!label) continue
    const style =
      typeof item.style === 'string' && OPTION_STYLES.has(item.style as LiveQuickOptionStyle)
        ? (item.style as LiveQuickOptionStyle)
        : 'normal'
    items.push({ id: item.id, label, style })
  }
  const total =
    typeof raw.total === 'number' && Number.isInteger(raw.total) && raw.total >= items.length
      ? raw.total
      : items.length
  const questionCount =
    typeof raw.questionCount === 'number' &&
    Number.isInteger(raw.questionCount) &&
    raw.questionCount >= 1
      ? raw.questionCount
      : 1
  const multiSelect = raw.multiSelect === true
  if (items.length === 0 && total === 0 && questionCount <= 1) return null
  return { target: raw.target, total, questionCount, multiSelect, items }
}

/**
 * An attention message from the host's parent, as the remote host reads it; null when it is not
 * one. The parent passes on the agent host's, so it is checked like any message across processes.
 */
export function parseAttention(value: unknown): Attention | null {
  if (typeof value !== 'object' || value === null) return null
  const {
    kind,
    sessionId,
    agentId,
    changedFiles,
    level,
    key,
    title,
    body,
    request,
    front,
    reminder,
    inboxItemId,
    parts,
  } = value as Record<string, unknown>
  if (typeof kind !== 'string' || !KINDS.includes(kind)) return null
  if (typeof title !== 'string' || typeof body !== 'string') return null
  if (title.length > MAX_TEXT || body.length > MAX_TEXT) return null
  const attention: Attention = {
    kind: kind as AttentionKind,
    title,
    body,
    inFront: false,
    devices: [],
  }
  if (kind === 'routine-paused' || kind === 'plan-limit') {
    if (!isId(agentId)) return null
    attention.agentId = agentId
    if (kind === 'plan-limit') {
      if (isId(key)) attention.limitKey = key
      if (level === 'near') attention.limitLevel = 'warning'
      else if (level === 'reached' || level === 'reset') attention.limitLevel = level
    }
  } else {
    if (!isId(sessionId)) return null
    attention.sessionId = sessionId
    if (kind === 'turn-ended' && typeof reminder === 'object' && reminder !== null) {
      attention.reminder = true
    }
    if (kind === 'turn-ended' && isId(inboxItemId)) {
      attention.inboxItemId = inboxItemId
    }
    if (isId(agentId)) attention.agentId = agentId
    if (
      typeof changedFiles === 'number' &&
      Number.isInteger(changedFiles) &&
      changedFiles > 0 &&
      changedFiles <= 10_000
    ) {
      attention.changedFiles = changedFiles
    }
    const background = attentionBackgroundTasks(value as HostAttention)
    if (background > 0) attention.body = t('push.stillRunning', { count: background, body })
    const made = parseAttentionParts(parts)
    if (made && (made.kind === 'turn-ended' ? kind === 'turn-ended' : kind === 'permission')) {
      attention.parts = made
    }
  }
  if (kind === 'permission' && typeof request === 'object' && request !== null) {
    const { id, allow, deny, actionKind, quickOptions, diffAdded, diffRemoved } = request as Record<
      string,
      unknown
    >
    if (isId(id)) {
      attention.requestId = id
      const allowed = parseAnswer(allow)
      if (allowed) {
        const denied = parseAnswer(deny)
        const actions: PushActions = { allow: allowed, ...(denied ? { deny: denied } : {}) }
        attention.actions = actions
      }
      if (typeof actionKind === 'string' && ACTION_KINDS.has(actionKind)) {
        attention.actionKind = actionKind as 'execute' | 'edit' | 'review' | 'question'
      }
      const parsedQuick = parseQuickOptions(quickOptions)
      if (parsedQuick) attention.quickOptions = parsedQuick
      if (typeof diffAdded === 'number' && Number.isInteger(diffAdded) && diffAdded >= 0) {
        attention.diffAdded = diffAdded
      }
      if (typeof diffRemoved === 'number' && Number.isInteger(diffRemoved) && diffRemoved >= 0) {
        attention.diffRemoved = diffRemoved
      }
    }
  }
  if (typeof front === 'object' && front !== null) {
    const { any, local, devices } = front as Record<string, unknown>
    attention.inFront = any === true
    if (typeof local === 'boolean') attention.localInFront = local
    if (Array.isArray(devices)) {
      attention.devices = devices.slice(0, MAX_FRONT_DEVICES).filter(isId)
    }
  }
  return attention
}

/** What waits for an answer by session, as the parent passes it on; null when it is not that. */
export function parseWaiting(value: unknown): Record<string, string[]> | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null
  const waiting: Record<string, string[]> = {}
  for (const [sessionId, ids] of Object.entries(value)) {
    if (!isId(sessionId) || !Array.isArray(ids) || !ids.every(isId)) return null
    waiting[sessionId] = ids
  }
  return waiting
}

/** Validates and parses a host live-activity snapshot forwarded across processes. */
export function parseHostActivity(value: unknown): HostActivitySnapshot | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null
  const raw = value as Record<string, unknown>
  if (!Array.isArray(raw.running) || !Array.isArray(raw.error) || !Array.isArray(raw.ended)) {
    return null
  }
  const running = parseRunningItems(raw.running, 50)
  let limit: HostActivityLimit | null = null
  if (typeof raw.limit === 'object' && raw.limit !== null) {
    const l = raw.limit as Record<string, unknown>
    if (isId(l.agentId) && typeof l.label === 'string' && l.label) {
      limit = {
        agentId: l.agentId,
        label: cutText(l.label, 60),
        ...(typeof l.planLabel === 'string' && l.planLabel
          ? { planLabel: cutText(l.planLabel, 80) }
          : {}),
        ...(typeof l.resetsAt === 'number' ? { resetsAt: l.resetsAt } : {}),
        ...(typeof l.pausedSessions === 'number' && l.pausedSessions > 0
          ? { pausedSessions: l.pausedSessions }
          : {}),
        ...(typeof l.pausedAt === 'number' && Number.isFinite(l.pausedAt) && l.pausedAt >= 0
          ? { pausedAt: l.pausedAt }
          : {}),
      }
    }
  }
  const waitingMeta: Record<string, HostActivityWaitingMeta> = {}
  if (
    typeof raw.waitingMeta === 'object' &&
    raw.waitingMeta !== null &&
    !Array.isArray(raw.waitingMeta)
  ) {
    for (const [sid, val] of Object.entries(raw.waitingMeta as Record<string, unknown>)) {
      if (!isId(sid) || typeof val !== 'object' || val === null) continue
      const m = val as Record<string, unknown>
      if (!isId(m.agentId) || typeof m.title !== 'string' || typeof m.since !== 'number') continue
      waitingMeta[sid] = {
        agentId: m.agentId,
        title: cutText(m.title, 200),
        since: m.since,
        ...(typeof m.project === 'string' && m.project ? { project: cutText(m.project, 120) } : {}),
      }
    }
  }
  const follow = parseFollowData(raw.follow)
  return {
    running,
    error: parseRecentItems(raw.error, 10),
    ended: parseRecentItems(raw.ended, 10),
    ...(Array.isArray(raw.background) ? { background: parseRecentItems(raw.background, 10) } : {}),
    limit,
    waitingMeta,
    ...(follow ? { follow } : {}),
  }
}
