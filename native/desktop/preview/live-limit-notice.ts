// Recompute the choice on the host adapter for each action. Only the display
// label and target id cross the UI boundary, never a model or permission map.
import { isDeepStrictEqual } from 'node:util'
import type { SessionSummary } from '@shared/agent-host'
import {
  chooseAtLimitTakeover,
  isQuotaLimitLastTurn,
  resolveAtLimitRule,
  type AtLimitCandidate,
} from '@shared/at-limit'
import { isWorktreeUnreadable } from '@shared/git'
import {
  evaluateSwitchAgentAvailability,
  resolveLimitReachedNotice,
} from '@shared/limit-reached-notice'
import { redactLogText } from '@shared/log/process-log'
import type { SettingsFile } from '@shared/settings'
import type { SessionView } from '@shared/thread'
import type { ServiceContext } from './live-services'
import type { WireLimitNotice } from './protocol'

export interface LimitContext {
  loaded: boolean
  candidates: (AtLimitCandidate & { startable: boolean; account?: string | null })[]
  settings?: Pick<SettingsFile, 'general' | 'atLimit'>
}

export type LimitSession = Pick<
  SessionView,
  | 'agentId'
  | 'status'
  | 'config'
  | 'provider'
  | 'pendingProvider'
  | 'heldOutside'
  | 'waitingBackground'
>

function label(value: string | undefined | null) {
  if (typeof value !== 'string') return ''
  return redactLogText(value.slice(0, 256))
    .replace(/[\p{Cc}\p{Cf}\p{Cs}]/gu, ' ')
    .trim()
}

function takeover(session: LimitSession, summary: SessionSummary, ctx: LimitContext, now: number) {
  if (!ctx.settings) return null
  const { agentId, config } = session
  const selected = (category: string) => {
    const option = config?.find((o) => o.category === category && o.type === 'select')
    return typeof option?.value === 'string' ? option.value : null
  }
  const home = summary.home ?? {
    agentId,
    model: selected('model') ?? summary.model ?? null,
    effort: selected('thought_level'),
    mode: selected('mode'),
  }
  const candidates = ctx.candidates.filter(
    (c) => c.registered !== false && !c.hidden && !c.uninstalled,
  )
  const rule = resolveAtLimitRule({
    agentId: home.agentId,
    atLimit: ctx.settings.atLimit,
    continueAfterLimit: ctx.settings.general.continueAfterLimit,
    autoSwitchAccountOnLimit: ctx.settings.general.autoSwitchAccountOnLimit,
    agentOrder: candidates.filter((c) => !c.disabled).map((c) => c.id),
  })
  if (rule.mode !== 'swap') return null
  return chooseAtLimitTakeover({
    home,
    homeConfig:
      home.agentId === agentId ? config : candidates.find((c) => c.id === home.agentId)?.config,
    currentAgentId: agentId,
    currentConfig: config,
    rule,
    candidates,
    now,
  }).target
}

export function sessionLimit(
  session: LimitSession,
  summary: SessionSummary | undefined,
  ctx: LimitContext | undefined,
  now: number,
) {
  if (!summary || summary.archivedAt != null || summary.agentId !== session.agentId) return null
  const { agentId, status, config, heldOutside } = session
  const current = ctx?.candidates.find((c) => c.id === agentId)
  const waitingBackground =
    session.waitingBackground === true || summary.phase === 'waiting_background'
  const agentName = label(current?.name) || label(agentId)
  const details = resolveLimitReachedNotice({
    status,
    waitingBackground,
    origin: summary.origin,
    config,
    summaryModel: summary.model,
    limits: current?.officialDisabled ? [] : current?.limits,
    lastTurn: summary.lastTurn,
    provider: session.provider,
    pendingProvider: session.pendingProvider,
    accountLabel: current?.account,
    agentName,
    mustSwitch:
      (ctx?.loaded && !current) ||
      current?.disabled ||
      current?.uninstalled ||
      current?.registered === false,
    unreadableWorktree:
      summary.worktree?.state === 'gone' && isWorktreeUnreadable(summary.worktree),
    now,
  })
  if (!details) return null
  const canSwitch =
    details.kind === 'stopped' &&
    evaluateSwitchAgentAvailability({
      status,
      waitingBackground,
      origin: summary.origin,
      currentAgentId: agentId,
      heldOutside,
      agentsLoaded: ctx?.loaded,
      candidates: ctx?.candidates ?? [],
    }).available
  const backup =
    ctx && canSwitch && isQuotaLimitLastTurn(summary.lastTurn)
      ? takeover(session, summary, ctx, now)
      : null
  const next =
    details.continuesAt !== null && details.continuesBy && details.continuesBy !== agentId
      ? label(ctx?.candidates.find((c) => c.id === details.continuesBy)?.name) ||
        label(details.continuesBy)
      : null
  const at = summary.lastTurn?.endedAt
  const notice: WireLimitNotice = {
    kind: details.kind,
    window: label(details.window),
    account: label(details.account),
    agent: agentName,
    agentId,
    at: typeof at === 'number' && Number.isSafeInteger(at) ? at : 0,
    resetsAt: details.resetsAt,
    continuesAt: details.continuesAt,
    ...(next ? { next, nextId: details.continuesBy } : {}),
    ...(details.resetPassed ? { resetPassed: true } : {}),
    ...(details.kind === 'stopped' &&
    details.continuesAt === null &&
    summary.lastTurn?.continuePaused?.reason === 'cold_cache'
      ? { coldCache: true }
      : {}),
    ...(heldOutside ? { heldOutside: true } : {}),
    canSwitch,
    ...(backup
      ? { backup: { id: backup.agentId, name: label(backup.name) || backup.agentId } }
      : {}),
  }
  return { notice, backup }
}

type Watch = {
  handle: string
  row: number
  view: LimitSession
  summary?: SessionSummary
  notice: WireLimitNotice | null
  timer?: ReturnType<typeof setTimeout>
}

export class LimitNotices {
  private readonly watched = new Map<string, Watch>()
  private queued = false

  private readonly unsubscribe?: () => void

  constructor(private readonly ctx: ServiceContext) {
    this.unsubscribe = ctx.onLimitContextChange?.(() => this.agentsChanged())
  }

  forget(id: string) {
    clearTimeout(this.watched.get(id)?.timer)
    this.watched.delete(id)
  }

  close() {
    this.unsubscribe?.()
    for (const id of this.watched.keys()) this.forget(id)
  }

  watch(row: number, handle: string, session: SessionView, summary?: SessionSummary) {
    this.forget(session.id)
    const { agentId, config, status, provider, pendingProvider, waitingBackground, heldOutside } =
      session
    const watch: Watch = {
      row,
      handle,
      summary,
      notice: null,
      view: { agentId, config, status, provider, pendingProvider, waitingBackground, heldOutside },
    }
    this.watched.set(session.id, watch)
    this.refresh(session.id, watch, false)
    return watch.notice
  }

  summary(summary: SessionSummary) {
    const watch = this.watched.get(summary.id)
    if (!watch) return
    if (summary.archivedAt != null) return this.forget(summary.id)
    watch.summary = summary
    watch.view.status = summary.status
    if (summary.status !== 'running' || summary.phase != null) {
      watch.view.waitingBackground = summary.phase === 'waiting_background'
    }
    this.refresh(summary.id, watch)
  }

  change(id: string, changes: Partial<SessionView>) {
    const watch = this.watched.get(id)
    if (!watch) return
    const view = watch.view
    if (changes.status !== undefined) view.status = changes.status
    if (changes.agentId !== undefined) view.agentId = changes.agentId
    if (changes.config !== undefined) view.config = changes.config
    if ('provider' in changes) view.provider = changes.provider
    if ('pendingProvider' in changes) view.pendingProvider = changes.pendingProvider
    if ('heldOutside' in changes) view.heldOutside = changes.heldOutside
    if ('waitingBackground' in changes) view.waitingBackground = changes.waitingBackground
    this.refresh(id, watch)
  }

  agentsChanged() {
    if (this.queued || !this.watched.size) return
    this.queued = true
    // LiveClient applies the agent event after dispatching it to the services.
    queueMicrotask(() => {
      this.queued = false
      if (!this.watched.size) return
      const ctx = this.ctx.limitContext?.()
      for (const [id, watch] of this.watched) {
        if (this.ctx.sessionDirectory.handleOf(id) !== watch.handle) this.forget(id)
        else this.refresh(id, watch, true, ctx)
      }
    })
  }

  private refresh(id: string, watch: Watch, emit = true, context?: LimitContext) {
    clearTimeout(watch.timer)
    if (
      !watch.notice &&
      (watch.view.status === 'awaiting_permission' ||
        (watch.view.status === 'running' &&
          !watch.view.waitingBackground &&
          watch.summary?.phase !== 'waiting_background'))
    )
      return
    const now = Date.now()
    const next =
      sessionLimit(watch.view, watch.summary, context ?? this.ctx.limitContext?.(), now)?.notice ??
      null
    const changed = !isDeepStrictEqual(watch.notice, next)
    watch.notice = next
    if (emit && changed)
      this.ctx.emit(0, { event: 'controlPatch', handle: watch.handle, limitNotice: next })
    if (!next) return
    const wake = Math.min(next.resetsAt ?? Infinity, next.continuesAt ?? Infinity)
    if (!Number.isFinite(wake) || wake <= now) return
    watch.timer = setTimeout(
      () => {
        if (this.watched.get(id) === watch) this.refresh(id, watch)
      },
      Math.min(2_147_483_647, wake - now + 1),
    )
    watch.timer.unref()
  }

  current(row: number, id: string, handle: string) {
    const watch = this.watched.get(id)
    if (!watch || watch.row !== row || watch.handle !== handle || this.ctx.session(row) !== id)
      return null
    return sessionLimit(watch.view, watch.summary, this.ctx.limitContext?.(), Date.now())
  }
}
